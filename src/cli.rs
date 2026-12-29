//! The console tools: plink, pscp and psftp.
use crate::{
    Protocol, VERSION,
    cmdline::{Cmdline, Tool, Usage},
    console::{self, Tty},
    files::{self, Copy, Local, Scp, Sftp, SftpString, clean, reason},
    share,
    ssh::Connection,
    transport::Front,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{BufRead, Write},
    path::Path,
    sync::Arc,
};

const PLINK: &str = include_str!("usage/plink.txt");
const PSCP: &str = include_str!("usage/pscp.txt");
const PSFTP: &str = include_str!("usage/psftp.txt");
const COMMANDS: &str = include_str!("usage/commands.txt");

fn usage(text: String) -> anyhow::Error {
    Usage(text).into()
}
/// Runs one of the tools and returns its exit code.
pub async fn main_for(name: &str) -> i32 {
    let (tool, help) = match name {
        "rs-pscp" => (Tool::Pscp, PSCP),
        "rs-psftp" => (Tool::Psftp, PSFTP),
        _ => (Tool::Plink, PLINK),
    };
    let result = async {
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if args.is_empty() && tool != Tool::Psftp {
            print!("{help}");
            return Ok(1);
        }
        let c = Cmdline::parse(tool, args)?;
        if ["--help", "-h", "-?"].iter().any(|f| c.flag(f)) {
            print!("{help}");
            return Ok(0);
        }
        if c.flag("-V") || c.flag("--version") {
            println!("{name}: Release {VERSION}");
            return Ok(0);
        }
        if c.flag("-pgpfp") {
            println!("The files of RS-Putty have no PGP signatures. Check them with SHA256SUMS.");
            return Ok(0);
        }
        match tool {
            Tool::Pscp => pscp(&c).await,
            Tool::Psftp => psftp(c).await,
            _ => plink(&c).await,
        }
    }
    .await;
    result.unwrap_or_else(|err| {
        let wrong_usage = err.is::<Usage>();
        eprintln!("{name}: {}", console::sanitise(&format!("{err:#}")));
        if wrong_usage {
            eprintln!("       try typing \"{name} --help\" for help");
        }
        1
    })
}

async fn plink(c: &Cmdline) -> Result<i32> {
    let (mut p, ready) = c.profile(Tool::Plink, c.host.as_deref())?;
    if !ready {
        return Err(usage("no valid host name provided".into()));
    }
    if p.protocol == Protocol::Supdup {
        bail!("this protocol needs a terminal. Open the session with RS-Putty instead");
    }
    if c.flag("-shareexists") {
        p.validate()?;
        return Ok(i32::from(!share::exists(&p).await));
    }
    if !c.words.is_empty() {
        p.options.command = c.words.join(" ");
        p.options.no_pty = !c.given("-t") || c.given("-T");
        p.options.subsystem = false;
    }
    if c.flag("-s") {
        ensure!(
            !p.options.command.is_empty(),
            "-s needs the name of a subsystem"
        );
        p.options.subsystem = true;
    }
    console::plink(p, c).await
}

/// Splits `[user@]host:path`. Drive letters are local paths.
fn remote(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            '/' | '\\' => return None,
            ':' if depth == 0 => {
                let drive = i == 1 && text.as_bytes()[0].is_ascii_alphabetic();
                return (!drive && i > 0).then(|| (&text[..i], &text[i + 1..]));
            }
            _ => {}
        }
    }
    None
}
/// Connects for one of the file tools.
async fn open(
    c: &Cmdline,
    tool: Tool,
    host: Option<&str>,
    port: Option<u32>,
) -> Result<Connection> {
    let (mut p, ready) = c.profile(tool, host)?;
    ensure!(ready, "Empty host name");
    if p.protocol != Protocol::Ssh {
        (p.protocol, p.port) = (Protocol::Ssh, 22);
    }
    if let Some(port) = port {
        p.port = port;
    }
    if p.user.is_empty() && tool == Tool::Pscp {
        p.user = std::env::var("USERNAME").unwrap_or_default();
        if c.flag("-v") {
            eprintln!("Guessing user name: {}", p.user);
        }
    }
    let log = console::open_log(&p, c.flag("-batch"))?;
    let front: Arc<dyn Front> = Tty::new(c, log);
    files::connect(&p, &front).await
}
async fn close(c: Connection) {
    let _ = c
        .handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
    // Leave time for the message to go out
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async {
        while !c.handle.is_closed() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
}

async fn pscp(c: &Cmdline) -> Result<i32> {
    ensure!(
        !(c.flag("-sftp") && c.flag("-scp")),
        "-sftp and -scp cannot be used together"
    );
    let mut copy = Copy {
        recursive: c.flag("-r"),
        preserve: c.flag("-p"),
        quiet: c.flag("-q"),
        verbose: c.flag("-v"),
        unsafe_names: c.flag("-unsafe"),
        ..Copy::default()
    };
    // Which protocols may be used, in order
    let (sftp, scp) = (!c.flag("-scp"), !c.flag("-sftp"));
    let options = [
        (copy.verbose, " -v"),
        (copy.recursive, " -r"),
        (copy.preserve, " -p"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, text)| *text)
    .collect::<String>();

    if c.flag("-ls") {
        let [target] = &c.words[..] else {
            return Err(usage("-ls needs exactly one remote name".into()));
        };
        let (host, path) = remote(target).context("Local file listing not supported")?;
        let path = if path.is_empty() { "." } else { path };
        let link = open(c, Tool::Pscp, Some(host), None).await?;
        let session = match sftp {
            true => Sftp::open(&link, !scp).await?,
            false => None,
        };
        let done = match session {
            Some(s) => list(&s, path.into(), None).await,
            None => {
                ensure!(scp, "the server does not support SFTP");
                Scp::listing(&link, &format!("ls -la {}", quote(path))).await?;
                true
            }
        };
        close(link).await;
        return Ok(i32::from(!done));
    }
    if c.words.len() < 2 {
        return Err(usage("a source and a target are needed".into()));
    }
    let (target, sources) = c.words.split_last().unwrap();
    if let Some((host, path)) = remote(target) {
        if let Some(s) = sources.iter().find(|s| remote(s).is_some()) {
            bail!("{s}: Remote to remote not supported");
        }
        let path = if path.is_empty() { "." } else { path };
        let wildcard = match &sources[0] {
            s if sources.len() == 1 => match files::local_files(s) {
                Local::Missing => bail!("{s}: No such file or directory"),
                Local::File(_) => false,
                Local::Wildcard(_) => true,
            },
            _ => true,
        };
        copy.into_dir = wildcard;
        let link = open(c, Tool::Pscp, Some(host), None).await?;
        let session = match sftp {
            true => Sftp::open(&link, !scp).await?,
            false => None,
        };
        if let Some(s) = session {
            copy.upload(&s, sources, path).await?;
        } else {
            ensure!(scp, "the server does not support SFTP");
            let dir = if wildcard { " -d" } else { "" };
            let command = format!("scp{options}{dir} -t {path}");
            Scp::open(&link, &command)
                .await?
                .upload(&mut copy, sources)
                .await?;
        }
        close(link).await;
    } else {
        let [source] = sources else {
            return Err(usage("more than one remote source not supported".into()));
        };
        let (host, path) = remote(source).context("Local to local copy not supported")?;
        let path = if path.is_empty() { "." } else { path };
        let link = open(c, Tool::Pscp, Some(host), None).await?;
        let session = match sftp {
            true => Sftp::open(&link, !scp).await?,
            false => None,
        };
        if let Some(s) = session {
            copy.download(&s, path, target).await?;
        } else {
            ensure!(scp, "the server does not support SFTP");
            let command = format!("scp{options} -f {path}");
            Scp::open(&link, &command)
                .await?
                .download(&mut copy, path, target)
                .await?;
        }
        close(link).await;
    }
    Ok(i32::from(copy.errors > 0))
}
fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\"'\"'"))
}
/// The listing line that the server sent, or one made from the attributes.
fn line_of(f: &russh_sftp::protocol::File) -> String {
    match f.longname.is_empty() {
        true => f.longname(),
        false => f.longname.clone(),
    }
}
/// Prints a directory, or the entries that match a pattern.
async fn list(s: &Sftp, dir: SftpString, pattern: Option<&str>) -> bool {
    let mut dir = dir;
    let mut pattern = pattern.map(str::to_string);
    if pattern.is_none() {
        let text = dir.to_string_lossy().into_owned();
        match files::unescape(&text) {
            Some(plain) => dir = plain.into(),
            None => {
                let (parent, name) = match text.rsplit_once('/') {
                    Some(("", name)) => ("/", name),
                    Some(pair) => pair,
                    None => (".", &text[..]),
                };
                let Some(parent) = files::unescape(parent) else {
                    println!("Multiple-level wildcards are not supported");
                    return false;
                };
                dir = parent.into();
                pattern = Some(name.into());
            }
        }
    }
    // The name of a file lists only that file
    if pattern.is_none()
        && let Ok(attrs) = s.stat(&dir).await
        && !attrs.file_type().is_dir()
    {
        let name = files::remote_name(&dir).to_vec();
        let parent = &dir[..dir.len() - name.len()];
        let parent = if parent.is_empty() { b"." } else { parent };
        if let Ok(entries) = s.list(&SftpString::from(parent)).await
            && let Some(f) = entries.iter().find(|f| *f.filename == name[..])
        {
            println!("{}", clean(line_of(f).as_bytes()));
            return true;
        }
    }
    println!("Listing directory {}", clean(&dir));
    match s.list(&dir).await {
        Ok(entries) => {
            for f in entries {
                if pattern
                    .as_ref()
                    .is_none_or(|p| files::matches(p, &f.filename.to_string_lossy()))
                {
                    println!("{}", clean(line_of(&f).as_bytes()));
                }
            }
            true
        }
        Err(e) => {
            println!("Unable to open {}: {}", clean(&dir), reason(&e));
            false
        }
    }
}

// ------------------------------------------------------------- psftp
struct Link {
    connection: Connection,
    sftp: Sftp,
    home: SftpString,
    dir: SftpString,
}
/// What to do after a command.
#[derive(PartialEq, Eq, Debug)]
enum Done {
    Ok,
    Failed,
    Quit,
}
impl From<bool> for Done {
    fn from(ok: bool) -> Self {
        if ok { Self::Ok } else { Self::Failed }
    }
}
/// Splits a command. A double quote joins words, and two of them are a literal one.
fn split_words(line: &str) -> Vec<String> {
    let line = line.trim_start_matches([' ', '\t']);
    if let Some(rest) = line.strip_prefix('!') {
        return vec!["!".into(), rest.into()];
    }
    if line.starts_with('#') {
        return vec![];
    }
    let mut words = vec![];
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            return words;
        }
        let mut word = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            match c {
                '"' if chars.next_if_eq(&'"').is_some() => word.push('"'),
                '"' => quoted = !quoted,
                ' ' | '\t' if !quoted => break,
                c => word.push(c),
            }
        }
        words.push(word);
    }
}
/// Adds and removes mode bits, such as `u+rwx,g-s` or an octal number.
fn parse_modes(text: &str) -> Result<(u32, u32), String> {
    if text.starts_with(|c: char| c.is_ascii_digit()) {
        return match u32::from_str_radix(text, 8) {
            Ok(mode) if mode <= 0o7777 => Ok((0o7777, mode)),
            _ => Err("numeric file modes should contain digits 0-7 only".into()),
        };
    }
    let (mut clear, mut set) = (0, 0);
    for part in text.split(',') {
        let Some(at) = part.find(['+', '-']) else {
            return Err(format!("file mode '{part}' is incomplete"));
        };
        let mut who = 0;
        for c in part[..at].chars() {
            who |= match c {
                'u' => 0o4700,
                'g' => 0o2070,
                'o' => 0o007,
                'a' => 0o777,
                _ => {
                    return Err(format!(
                        "file mode '{part}' contains unrecognised user/group/other specifier '{c}'"
                    ));
                }
            };
        }
        let bits = &part[at + 1..];
        if bits.is_empty() {
            return Err(format!("file mode '{part}' is incomplete"));
        }
        let mut mask = 0;
        for c in bits.chars() {
            mask |= match c {
                'r' => who & 0o444,
                'w' => who & 0o222,
                'x' => who & 0o111,
                't' => 0o1000,
                's' if who & 0o007 == 0 && who & 0o6000 != 0 => who & 0o6000,
                's' => {
                    return Err(format!(
                        "file mode '{part}': set[ug]id bit should be used with exactly one of u or g only"
                    ));
                }
                _ => {
                    return Err(format!(
                        "file mode '{part}' contains unrecognised permission '{c}'"
                    ));
                }
            };
            if who == 0 && c != 't' {
                return Err(format!(
                    "file mode '{part}' contains no user/group/other specifier"
                ));
            }
        }
        if part.as_bytes()[at] == b'+' {
            set |= mask;
            clear &= !mask;
        } else {
            clear |= mask;
            set &= !mask;
        }
    }
    Ok((clear, set))
}
/// Name, whether the list shows it, one line of help and the full text.
fn commands() -> impl Iterator<Item = (&'static str, bool, &'static str, &'static str)> {
    COMMANDS[1..].split("\n@").map(|entry| {
        let (head, long) = entry.split_once('\n').unwrap_or((entry, ""));
        let mut fields = head.splitn(3, '|');
        let mut next = || fields.next().unwrap_or_default();
        (next(), next() == "true", next(), long)
    })
}
fn help(names: &[String]) {
    if names.is_empty() {
        for (name, listed, short, long) in commands() {
            if listed {
                let short = if long.is_empty() {
                    format!("same as '{short}'")
                } else {
                    short.into()
                };
                println!("{name:<8}{short}");
            }
        }
        return;
    }
    let find = |name: &str| commands().find(|c| c.0 == name);
    for name in names {
        match find(name) {
            None => println!("help: {name}: command not found"),
            Some((_, _, short, long)) => {
                let long = if long.is_empty() {
                    find(short).map_or("", |c| c.3)
                } else {
                    long
                };
                println!("{name}{}", long.trim_end_matches('\n'));
            }
        }
    }
}

struct Psftp {
    c: Cmdline,
    link: Option<Link>,
}
impl Psftp {
    async fn connect(&mut self, host: Option<&str>, port: Option<u32>) -> Result<()> {
        let connection = open(&self.c, Tool::Psftp, host, port).await?;
        let sftp = Sftp::open(&connection, true)
            .await?
            .context("the server does not support SFTP")?;
        let home = match sftp.realpath(&".".into()).await {
            Ok(home) => {
                println!("Remote working directory is {}", clean(&home));
                home
            }
            Err(e) => {
                eprintln!("Could not resolve home directory: {}", reason(&e));
                ".".into()
            }
        };
        self.link = Some(Link {
            connection,
            sftp,
            dir: home.clone(),
            home,
        });
        Ok(())
    }
    async fn command(&mut self, words: Vec<String>) -> Result<Done> {
        let Some(name) = words.first().map(|w| w.to_ascii_lowercase()) else {
            return Ok(Done::Ok);
        };
        let args = &words[1..];
        match name.as_str() {
            "bye" | "exit" | "quit" => return Ok(Done::Quit),
            "help" => {
                help(args);
                return Ok(Done::Ok);
            }
            "!" => {
                let shell = std::env::var_os("COMSPEC").unwrap_or("cmd.exe".into());
                use std::os::windows::process::CommandExt;
                let mut command = std::process::Command::new(shell);
                if !args[0].trim().is_empty() {
                    command.raw_arg("/s /c").raw_arg(format!("\"{}\"", args[0]));
                }
                return Ok(command.status()?.success().into());
            }
            "lcd" => {
                let Some(dir) = args.first() else {
                    println!("lcd: expects a local directory name");
                    return Ok(Done::Failed);
                };
                if let Err(e) = std::env::set_current_dir(dir) {
                    println!("lcd: unable to change directory: {e}");
                    return Ok(Done::Failed);
                }
                println!(
                    "New local directory is {}",
                    std::env::current_dir()?.display()
                );
                return Ok(Done::Ok);
            }
            "lpwd" => {
                println!(
                    "Current local directory is {}",
                    std::env::current_dir()?.display()
                );
                return Ok(Done::Ok);
            }
            "open" => {
                if self.link.is_some() {
                    println!("rs-psftp: already connected");
                    return Ok(Done::Failed);
                }
                let Some(host) = args.first() else {
                    println!("open: expects a host name");
                    return Ok(Done::Failed);
                };
                let port = match args.get(1).map(|p| p.parse::<u16>()) {
                    Some(Err(_) | Ok(0)) => {
                        println!("open: invalid port number");
                        return Ok(Done::Failed);
                    }
                    port => port.and_then(|p| p.ok()).map(u32::from),
                };
                self.connect(Some(host), port).await?;
                return Ok(Done::Ok);
            }
            name if !commands().any(|c| c.0 == name) => {
                println!("rs-psftp: unknown command \"{}\"", words[0]);
                return Ok(Done::Failed);
            }
            _ => {}
        }
        if name == "close" {
            let Some(link) = self.link.take() else {
                println!("rs-psftp: not connected to a host; use \"open host.name\"");
                return Ok(Done::Failed);
            };
            drop(link.sftp);
            close(link.connection).await;
            return Ok(Done::Ok);
        }
        let Some(link) = &mut self.link else {
            println!("rs-psftp: not connected to a host; use \"open host.name\"");
            return Ok(Done::Failed);
        };
        let done = link.command(&name, args).await;
        ensure!(
            !link.connection.handle.is_closed(),
            "the connection was closed"
        );
        Ok(done.into())
    }
}
impl Link {
    /// Absolute name of a remote file.
    async fn canonical(&self, name: &str) -> SftpString {
        let full = if name.starts_with('/') {
            SftpString::from(name)
        } else {
            self.dir.join(name)
        };
        if let Ok(path) = self.sftp.realpath(&full).await {
            return path;
        }
        // The file may not exist yet, but its directory should
        let trimmed = full.strip_suffix(b"/").unwrap_or(&full);
        let last = files::remote_name(trimmed);
        let parent = &trimmed[..trimmed.len() - last.len()];
        if matches!(last, b"." | b"..") || parent.is_empty() {
            return full;
        }
        match self.sftp.realpath(&SftpString::from(parent)).await {
            Ok(path) => path.join(last),
            Err(_) => full,
        }
    }
    /// Remote names behind a possible wildcard, as the user wrote them.
    async fn expand(&self, name: &str) -> Option<Vec<String>> {
        if let Some(plain) = files::unescape(name) {
            return Some(vec![plain]);
        }
        let (prefix, pattern) = match name.rfind('/') {
            Some(i) => name.split_at(i + 1),
            None => ("", name),
        };
        let Some(plain) = files::unescape(prefix) else {
            println!("Multiple-level wildcards are not supported");
            return None;
        };
        let dir = self
            .canonical(if plain.is_empty() { "." } else { &plain })
            .await;
        let entries = match self.sftp.list(&dir).await {
            Ok(entries) => entries,
            Err(e) => {
                println!("Unable to open {}: {}", clean(&dir), reason(&e));
                return None;
            }
        };
        let names: Vec<String> = entries
            .iter()
            .map(|f| f.filename.to_string_lossy().into_owned())
            .filter(|n| n != "." && n != ".." && files::matches(pattern, n))
            .filter(|n| !n.contains('/'))
            .map(|n| format!("{plain}{n}"))
            .collect();
        if names.is_empty() {
            println!("{name}: nothing matched");
            return None;
        }
        Some(names)
    }
    async fn command(&mut self, name: &str, args: &[String]) -> bool {
        match name {
            "pwd" => {
                println!("Remote directory is {}", clean(&self.dir));
                true
            }
            "cd" => {
                let dir = match args.first() {
                    None => self.home.clone(),
                    Some(dir) => self.canonical(dir).await,
                };
                if let Err(e) = self.sftp.list(&dir).await {
                    println!("Directory {}: {}", clean(&dir), reason(&e));
                    return false;
                }
                println!("Remote directory is now {}", clean(&dir));
                self.dir = dir;
                true
            }
            "ls" | "dir" => self.ls(args).await,
            "get" | "mget" | "reget" => self.get(name, args).await,
            "put" | "mput" | "reput" => self.put(name, args).await,
            "mkdir" => {
                if args.is_empty() {
                    println!("mkdir: expects a directory");
                    return false;
                }
                let mut ok = true;
                for name in args {
                    let dir = self.canonical(name).await;
                    let made = self.sftp.mkdir(&dir).await;
                    ok &= report("mkdir", &dir, made);
                }
                ok
            }
            "rmdir" | "rm" | "del" | "delete" => {
                let dirs = name == "rmdir";
                let shown = if dirs { "rmdir" } else { "rm" };
                if args.is_empty() {
                    println!(
                        "{shown}: expects a {}",
                        if dirs { "directory" } else { "filename" }
                    );
                    return false;
                }
                let mut ok = true;
                for arg in args {
                    let Some(names) = self.expand(arg).await else {
                        ok = false;
                        continue;
                    };
                    for name in names {
                        let path = self.canonical(&name).await;
                        let done = if dirs {
                            self.sftp.rmdir(&path).await
                        } else {
                            self.sftp.remove(&path).await
                        };
                        ok &= report(shown, &path, done);
                    }
                }
                ok
            }
            "mv" | "ren" | "rename" => self.mv(args).await,
            "chmod" => self.chmod(args).await,
            _ => false,
        }
    }
    async fn ls(&self, args: &[String]) -> bool {
        let given = args.first().map_or("", |a| a);
        if files::unescape(given).is_some() {
            let plain = if given.is_empty() { "." } else { given };
            let dir = self
                .canonical(&files::unescape(plain).unwrap_or_default())
                .await;
            // The name is already plain, so its own special characters are not wildcards
            let mut escaped = String::new();
            for c in dir.to_string_lossy().chars() {
                if "*?[]\\".contains(c) {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            return list(&self.sftp, escaped.into(), None).await;
        }
        let (dir, pattern) = match given.rfind('/') {
            Some(i) => given.split_at(i + 1),
            None => (".", given),
        };
        let Some(dir) = files::unescape(dir) else {
            println!("Multiple-level wildcards are not supported");
            return false;
        };
        let dir = self.canonical(&dir).await;
        list(&self.sftp, dir, Some(pattern)).await
    }
    /// Splits off `-r` and `--`.
    fn options<'a>(name: &str, args: &'a [String]) -> Option<(bool, &'a [String])> {
        let mut recurse = false;
        let mut rest = args;
        while let Some(option) = rest.first().filter(|a| a.starts_with('-')) {
            rest = &rest[1..];
            match option.as_str() {
                "--" => break,
                "-r" => recurse = true,
                _ => {
                    println!("{name}: unrecognised option '{option}'");
                    return None;
                }
            }
        }
        if rest.is_empty() {
            println!("{name}: expects a filename");
            return None;
        }
        Some((recurse, rest))
    }
    async fn get(&self, name: &str, args: &[String]) -> bool {
        let Some((recurse, args)) = Self::options(name, args) else {
            return false;
        };
        let mut pairs = vec![];
        if name == "mget" {
            for arg in args {
                for remote in self.expand(arg).await.unwrap_or_default() {
                    pairs.push((remote, None));
                }
            }
        } else {
            pairs.push((args[0].clone(), args.get(1).cloned()));
        }
        for (remote, local) in pairs {
            let path = self.canonical(&remote).await;
            let local = local.unwrap_or_else(|| {
                let name = String::from_utf8_lossy(files::remote_name(remote.as_bytes()));
                name.into_owned()
            });
            if local.is_empty() || local.contains(':') && !remote.contains(&local) {
                // A drive or a stream is fine when the user wrote it
            } else if !files::safe_name(&local) && args.len() < 2 {
                println!("{name}: a local name is needed for {}", clean(&path));
                return false;
            }
            let got = self
                .sftp
                .get_tree(path, local, recurse, name == "reget")
                .await;
            if let Err(e) = got {
                println!("{e:#}");
                return false;
            }
        }
        true
    }
    async fn put(&self, name: &str, args: &[String]) -> bool {
        let Some((recurse, args)) = Self::options(name, args) else {
            return false;
        };
        let mut pairs = vec![];
        if name == "mput" {
            for arg in args {
                match files::local_files(arg) {
                    Local::Wildcard(list) => pairs.extend(list.into_iter().map(|f| (f, None))),
                    Local::File(f) => pairs.push((f, None)),
                    Local::Missing => println!("{arg}: nothing matched"),
                }
            }
        } else {
            pairs.push((args[0].clone(), args.get(1).cloned()));
        }
        for (local, remote) in pairs {
            let remote = remote.unwrap_or_else(|| files::local_name(&local).into());
            let path = self.canonical(&remote).await;
            let put = self
                .sftp
                .put_tree(local, path, recurse, name == "reput")
                .await;
            if let Err(e) = put {
                println!("{e:#}");
                return false;
            }
        }
        true
    }
    async fn mv(&self, args: &[String]) -> bool {
        let Some((target, sources)) = args.split_last().filter(|(_, s)| !s.is_empty()) else {
            println!("mv: expects two filenames");
            return false;
        };
        let target = self.canonical(target).await;
        let into_dir = self.sftp.is_dir(&target).await;
        if (sources.len() > 1 || files::unescape(&sources[0]).is_none()) && !into_dir {
            println!(
                "mv: multiple or wildcard arguments require the destination to be a directory"
            );
            return false;
        }
        let mut ok = true;
        for source in sources {
            let Some(names) = self.expand(source).await else {
                ok = false;
                continue;
            };
            for name in names {
                let from = self.canonical(&name).await;
                let to = match into_dir {
                    true => target.join(files::remote_name(&from)),
                    false => target.clone(),
                };
                match self.sftp.rename(&from, &to).await {
                    Ok(()) => println!("{} -> {}", clean(&from), clean(&to)),
                    Err(e) => {
                        println!("mv {} {}: {}", clean(&from), clean(&to), reason(&e));
                        ok = false;
                    }
                }
            }
        }
        ok
    }
    async fn chmod(&self, args: &[String]) -> bool {
        if args.len() < 2 {
            println!("chmod: expects a mode specifier and a filename");
            return false;
        }
        let (clear, set) = match parse_modes(&args[0]) {
            Ok(modes) => modes,
            Err(text) => {
                println!("chmod: {text}");
                return false;
            }
        };
        let mut ok = true;
        for arg in &args[1..] {
            let Some(names) = self.expand(arg).await else {
                ok = false;
                continue;
            };
            for name in names {
                let path = self.canonical(&name).await;
                let old = match self.sftp.stat(&path).await {
                    Ok(attrs) => attrs.permissions.unwrap_or(0) & 0o7777,
                    Err(e) => {
                        println!("get attrs for {}: {}", clean(&path), reason(&e));
                        ok = false;
                        continue;
                    }
                };
                let new = old & !clear | set;
                match self.sftp.set_mode(&path, new).await {
                    Ok(()) => println!("{}: {old:04o} -> {new:04o}", clean(&path)),
                    Err(e) => {
                        println!("set attrs for {}: {}", clean(&path), reason(&e));
                        ok = false;
                    }
                }
            }
        }
        ok
    }
}
fn report(
    command: &str,
    path: &SftpString,
    result: russh_sftp::client::rawsession::SftpResult<()>,
) -> bool {
    match &result {
        Ok(()) => println!("{command} {}: OK", clean(path)),
        Err(e) => println!("{command} {}: {}", clean(path), reason(e)),
    }
    result.is_ok()
}
async fn psftp(c: Cmdline) -> Result<i32> {
    let batch = c.batch_file.clone();
    let (echo, go_on) = (c.flag("-bc"), c.flag("-be"));
    let host = c.host.clone();
    let mut session = Psftp { c, link: None };
    if host.is_some() || session.c.given("-load") {
        session.connect(host.as_deref(), None).await?;
    } else {
        println!("rs-psftp: no hostname specified; use \"open host.name\" to connect");
    }
    let mut script = match &batch {
        Some(name) => {
            ensure!(Path::new(name).is_file(), "unable to open {name}");
            let file =
                std::fs::File::open(name).with_context(|| format!("unable to open {name}"))?;
            Some(std::io::BufReader::new(file))
        }
        None => None,
    };
    let mut code = 0;
    loop {
        if script.is_none() || echo {
            print!("psftp> ");
            std::io::stdout().flush()?;
        }
        let line = match &mut script {
            Some(file) => {
                let mut line = vec![];
                (file.read_until(b'\n', &mut line)? > 0)
                    .then(|| String::from_utf8_lossy(&line).trim_end().to_string())
            }
            None => {
                let read = tokio::task::spawn_blocking(|| console::read_line(true));
                read.await?.ok().map(|l| l.to_string())
            }
        };
        let Some(line) = line else {
            if script.is_none() || echo {
                println!("quit");
            }
            break;
        };
        if script.is_some() && echo {
            println!("{line}");
        }
        match session
            .command(split_words(line.trim_start_matches('\u{feff}')))
            .await?
        {
            Done::Quit => break,
            Done::Failed if script.is_some() && !go_on => {
                code = 2;
                break;
            }
            _ => {}
        }
    }
    if let Some(link) = session.link.take() {
        drop(link.sftp);
        close(link.connection).await;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_names() {
        assert_eq!(remote("me@host:/a:b"), Some(("me@host", "/a:b")));
        assert_eq!(remote("[::1]:x"), Some(("[::1]", "x")));
        assert_eq!(remote("host:"), Some(("host", "")));
        for local in ["C:\\x", "c:x", "./a:b", "file.txt", ":x"] {
            assert_eq!(remote(local), None, "{local}");
        }
    }
    #[test]
    fn command_words() {
        assert_eq!(
            split_words("a \"second word\" \"this has \"\"quotes\"\" in\" and\"\"this\"\""),
            ["a", "second word", "this has \"quotes\" in", "and\"this\""]
        );
        assert_eq!(split_words("  !dir \"x\""), ["!", "dir \"x\""]);
        assert!(split_words("# note").is_empty() && split_words("  ").is_empty());
    }
    #[test]
    fn modes() {
        let apply = |old: u32, text: &str| {
            let (clear, set) = parse_modes(text).unwrap();
            old & !clear | set
        };
        assert_eq!(apply(0o600, "755"), 0o755);
        assert_eq!(apply(0o644, "u+x,go-r"), 0o700);
        assert_eq!(apply(0o755, "a-rwx"), 0);
        assert_eq!(apply(0o755, "g+s,+t"), 0o3755);
        for bad in ["888", "u", "u+", "z+r", "+r", "a+s", "u+q"] {
            assert!(parse_modes(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn help_texts() {
        assert_eq!(commands().count(), 28);
        for (name, _, short, long) in commands() {
            assert!(!short.is_empty(), "{name}");
            assert!(
                !long.is_empty() || commands().any(|c| c.0 == short),
                "{name}"
            );
        }
    }
}
