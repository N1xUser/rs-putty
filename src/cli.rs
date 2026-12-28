use crate::{PIPE, Profile, Session, connect, dialog};
use anyhow::{Context, Result, bail, ensure};
use russh::{
    ChannelMsg,
    keys::{self, agent::client::AgentClient},
};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use std::io::{IsTerminal, Write};
use tokio::io::AsyncWriteExt;
use zeroize::Zeroizing;

fn confirm(msg: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        eprintln!("{msg}\nInteractive confirmation is required.");
        return false;
    }
    eprint!("{msg} [yes/no] ");
    let mut a = String::new();
    std::io::stdin().read_line(&mut a).is_ok()
        && matches!(a.trim().to_ascii_lowercase().as_str(), "yes" | "y")
}
fn secret(prompt: &str) -> Result<Zeroizing<String>> {
    Ok(Zeroizing::new(rpassword::prompt_password(prompt)?))
}
async fn login(target: &str, mut p: Profile, batch: bool) -> Result<Session> {
    if let Some((user, host)) = target.rsplit_once('@') {
        p.user = user.into();
        p.host = host.into();
    } else {
        p.host = target.into();
    }
    p.host = p.host.trim_start_matches('[').trim_end_matches(']').into();
    p.validate()?;
    let pass = if p.agent || (!p.key.is_empty() && keys::load_secret_key(&p.key, None).is_ok()) {
        Zeroizing::default()
    } else {
        ensure!(
            !batch,
            "Batch mode requires an agent or a key without a passphrase."
        );
        secret(if p.key.is_empty() {
            "SSH password: "
        } else {
            "Passphrase: "
        })?
    };
    connect(&p, &pass, Box::new(move |msg| !batch && confirm(msg))).await
}
async fn execute(s: &Session, cmd: String) -> Result<i32> {
    let mut ch = s.channel_open_session().await?;
    if cmd.is_empty() {
        ch.request_shell(true).await?
    } else {
        ch.exec(true, cmd).await?
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = [0u8; 16384];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut eof = false;
    let mut exit = 1;
    loop {
        tokio::select! {
            data=rx.recv(),if !eof=>if let Some(v)=data{ch.data(v.as_slice()).await?}else{eof=true;ch.eof().await?},
            msg=ch.wait()=>match msg{
                Some(ChannelMsg::Data{data})=>{std::io::stdout().write_all(&data)?;std::io::stdout().flush()?;}
                Some(ChannelMsg::ExtendedData{data,..})=>std::io::stderr().write_all(&data)?,
                Some(ChannelMsg::ExitStatus{exit_status})=>exit=exit_status as i32,
                Some(ChannelMsg::Failure)=>bail!("The server rejected the command."),
                Some(ChannelMsg::Close)|None=>break,
                _=>{}
            }
        }
    }
    Ok(exit)
}
async fn files(s: &Session) -> Result<SftpSession> {
    let ch = s.channel_open_session().await?;
    ch.request_subsystem(true, "sftp").await?;
    Ok(SftpSession::new(ch.into_stream()).await?)
}
async fn copy(s: &SftpSession, remote: &str, local: &str, download: bool) -> Result<()> {
    let n = if download {
        let mut from = s.open(remote).await?;
        let mut to = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(local)
            .await?;
        let n = tokio::io::copy(&mut from, &mut to).await?;
        to.flush().await?;
        n
    } else {
        let mut from = tokio::fs::File::open(local).await?;
        let mut to = s
            .open_with_flags(
                remote,
                OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE,
            )
            .await?;
        let n = tokio::io::copy(&mut from, &mut to).await?;
        to.shutdown().await?;
        n
    };
    eprintln!("{n} bytes");
    Ok(())
}
fn remote(s: &str) -> Option<(&str, &str)> {
    let (host, path) = s
        .split_once("]:")
        .map(|(h, p)| (&s[..h.len() + 1], p))
        .or_else(|| s.split_once(':'))?;
    if host.is_empty()
        || host.contains(['\\', '/'])
        || (host.len() == 1 && host.as_bytes()[0].is_ascii_alphabetic())
    {
        None
    } else {
        Some((host, path))
    }
}
async fn sftp(s: SftpSession) -> Result<()> {
    let mut cwd = s.canonicalize(".").await?.to_string();
    loop {
        print!("rs-psftp> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            break;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        let path = |f: &str| {
            if f.starts_with('/') {
                f.to_string()
            } else {
                format!("{}/{f}", cwd.trim_end_matches('/'))
            }
        };
        match &words[..] {
            ["quit" | "bye" | "exit"] => break,
            ["pwd"] => println!("{cwd}"),
            ["ls"] | ["ls", _] => {
                for item in s.read_dir(path(words.get(1).unwrap_or(&"."))).await? {
                    println!("{}", item.file_name());
                }
            }
            ["cd", dir] => {
                let next = s.canonicalize(path(dir)).await?;
                ensure!(s.metadata(next.clone()).await?.is_dir(), "Not a directory");
                cwd = next.to_string();
            }
            ["get", src, dst] => copy(&s, &path(src), dst, true).await?,
            ["put", src, dst] => copy(&s, &path(dst), src, false).await?,
            ["mkdir", dir] => s.create_dir(path(dir)).await?,
            [] => {}
            _ => println!(
                "pwd | cd path | ls [path] | mkdir path | get remote local | put local remote | quit"
            ),
        }
    }
    s.close().await?;
    Ok(())
}
fn generate(path: &str, gui: bool) -> Result<()> {
    let prompt = if gui { dialog::password } else { secret };
    let pass = prompt("New passphrase: ")?;
    ensure!(!pass.is_empty(), "A passphrase is required.");
    ensure!(
        pass == prompt("Repeat the passphrase: ")?,
        "The passphrases do not match."
    );
    let pubtext = write_key(path, &pass)?;
    if gui {
        dialog::notify(
            "rs-puttygen",
            &format!("Encrypted private key: {path}\nPublic key: {path}.pub"),
            false,
        )
    } else {
        println!("{pubtext}")
    }
    Ok(())
}
fn write_key(path: &str, pass: &str) -> Result<String> {
    ensure!(
        !std::path::Path::new(&format!("{path}.pub")).try_exists()?,
        "The public key file already exists."
    );
    let mut rng = rand::rng();
    let key = keys::PrivateKey::random(&mut rng, keys::Algorithm::Ed25519)?;
    let pubtext = key.public_key().to_openssh()?;
    let private = key
        .encrypt(&mut rng, pass.as_bytes())?
        .to_openssh(ssh_key::LineEnding::LF)?;
    let mut output = std::fs::File::create_new(path)?;
    output.write_all(private.as_bytes())?;
    std::fs::File::create_new(format!("{path}.pub"))?.write_all(pubtext.as_bytes())?;
    Ok(pubtext)
}
async fn agent(args: &[String], gui: bool) -> Result<()> {
    let mut agent = AgentClient::connect_named_pipe(PIPE)
        .await
        .context("Could not open the Windows OpenSSH agent")?;
    if gui {
        let lines = agent
            .request_identities()
            .await?
            .iter()
            .map(|id| {
                id.public_key()
                    .fingerprint(keys::HashAlg::Sha256)
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !dialog::add_key(if lines.is_empty() {
            "No keys loaded"
        } else {
            &lines
        }) {
            return Ok(());
        }
        if let Some(path) = dialog::file(false) {
            let key = match keys::load_secret_key(&path, None) {
                Ok(k) => k,
                Err(_) => {
                    keys::load_secret_key(&path, Some(&dialog::password("Key passphrase: ")?))?
                }
            };
            agent.add_identity(&key, &[]).await?;
            dialog::notify(
                "rs-pageant",
                "Key added to the Windows OpenSSH agent.",
                false,
            );
        }
        return Ok(());
    }
    match args {
        [] => {
            for id in agent.request_identities().await? {
                println!(
                    "{} {}",
                    id.public_key().fingerprint(keys::HashAlg::Sha256),
                    id.comment()
                );
            }
        }
        [path] => {
            let key = match keys::load_secret_key(path, None) {
                Ok(k) => k,
                Err(_) => keys::load_secret_key(path, Some(&secret("Passphrase: ")?))?,
            };
            agent.add_identity(&key, &[]).await?;
            println!("{}", key.public_key().fingerprint(keys::HashAlg::Sha256));
        }
        _ => bail!("Usage: rs-pageant [key]"),
    }
    Ok(())
}
pub async fn main_for(name: &str) -> Result<i32> {
    let tool = name.strip_prefix("rs-").unwrap_or(name);
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if matches!(tool, "pageant" | "puttygen")
        && (args == ["--gui"] || (args.is_empty() && dialog::graphical()))
    {
        let result = if tool == "pageant" {
            agent(&[], true).await
        } else if let Some(path) = dialog::file(true) {
            generate(&path, true)
        } else {
            Ok(())
        };
        if let Err(err) = result {
            dialog::notify("rs-putty", &format!("{err:#}"), true);
            return Ok(1);
        }
        return Ok(0);
    }
    let usage = match tool {
        "puttygen" => "rs-puttygen -t ed25519 -o file",
        "pageant" => "rs-pageant [OpenSSH key]",
        "plink" => "rs-plink [-P port] [-i key | -agent] [-batch] user@host [command]",
        "pscp" => {
            "rs-pscp [-P port] [-i key | -agent] [-batch] source destination   (remote user@host:path)"
        }
        _ => "rs-psftp [-P port] [-i key | -agent] [-batch] user@host",
    };
    if args.first().is_some_and(|s| s == "--help" || s == "-h")
        || args.is_empty() && tool != "pageant"
    {
        println!("{usage}");
        return Ok(0);
    }
    if tool == "puttygen" {
        let a: Vec<_> = args.iter().map(String::as_str).collect();
        match &a[..] {
            ["-t", "ed25519", "-o", path] | ["-o", path] => generate(path, false)?,
            _ => bail!("{usage}"),
        }
        return Ok(0);
    }
    if tool == "pageant" {
        agent(&args, false).await?;
        return Ok(0);
    }
    let mut p = Profile::default();
    let mut batch = false;
    while args.first().is_some_and(|s| s.starts_with('-')) {
        let flag = args.remove(0);
        match flag.as_str() {
            "-agent" => p.agent = true,
            "-batch" => batch = true,
            "-ssh" => {}
            "-P" | "-i" | "-l" => {
                ensure!(!args.is_empty(), "{usage}");
                let v = args.remove(0);
                match flag.as_str() {
                    "-P" => p.port = v.parse()?,
                    "-i" => p.key = v,
                    _ => p.user = v,
                }
            }
            _ => bail!("{usage}"),
        }
    }
    ensure!(
        !args.is_empty() && !(p.agent && !p.key.is_empty()),
        "{usage}"
    );
    if tool == "pscp" {
        ensure!(args.len() == 2, "{usage}");
        let (host, path, local, down) = match (remote(&args[0]), remote(&args[1])) {
            (Some((h, r)), None) => (h, r, &args[1], true),
            (None, Some((h, r))) => (h, r, &args[0], false),
            _ => bail!("{usage}"),
        };
        let session = login(host, p, batch).await?;
        let s = files(&session).await?;
        copy(&s, path, local, down).await?;
        s.close().await?;
    } else {
        let session = login(&args[0], p, batch).await?;
        if tool == "plink" {
            return execute(&session, args[1..].join(" ")).await;
        }
        sftp(files(&session).await?).await?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_key_pair() -> Result<()> {
        let file = std::env::temp_dir().join(format!("test-key-{}", rand::random::<u64>()));
        let path = file.to_str().unwrap();
        let pass = "demo test only";
        let public = write_key(path, pass)?;
        assert!(keys::load_secret_key(path, None).is_err());
        assert_eq!(
            keys::load_secret_key(path, Some(pass))?
                .public_key()
                .to_openssh()?,
            public
        );
        assert!(write_key(path, pass).is_err());
        std::fs::remove_file(path)?;
        std::fs::remove_file(format!("{path}.pub"))?;
        Ok(())
    }
    #[test]
    fn windows_paths() {
        assert_eq!(remote(r"D:\VM Tools\file.txt"), None);
        assert_eq!(remote("user@host:/dir/a"), Some(("user@host", "/dir/a")));
        assert_eq!(remote("user@[::1]:a"), Some(("user@[::1]", "a")));
    }
}
