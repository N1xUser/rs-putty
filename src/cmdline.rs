//! Options of the command line, shared by the window and the console tools.
use crate::{
    DEFAULT_SESSION, Profile, Protocol, blank_profile, load_sessions,
    ssh::{self, split_port},
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Putty,
    Plink,
    Pscp,
    Psftp,
}
/// A wrong command line, as opposed to a session that failed.
#[derive(Debug)]
pub struct Usage(pub String);
impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Usage {}

#[derive(Debug, Default)]
pub struct Cmdline {
    /// Options of the session, in the order they were given.
    options: Vec<(String, String)>,
    /// Host name or saved session.
    pub host: Option<String>,
    /// Words after the options.
    pub words: Vec<String>,
    /// Options without a value that belong to one of the tools.
    pub flags: HashSet<String>,
    /// File given with `-b`.
    pub batch_file: Option<String>,
}
const WITH_VALUE: &[&str] = &[
    "-load",
    "-l",
    "-loghost",
    "-preconnectcommand",
    "-hostkey",
    "-P",
    "-pw",
    "-pwfile",
    "-i",
    "-cert",
    "-sessionlog",
    "-sshlog",
    "-sshrawlog",
    "-proxycmd",
    "-m",
    "-L",
    "-R",
    "-D",
    "-nc",
    "-sercfg",
];
/// These make no sense while copying files.
const INTERACTIVE: &[&str] = &[
    "-m", "-L", "-R", "-D", "-nc", "-sercfg", "-A", "-a", "-X", "-x", "-t", "-T", "-N", "-telnet",
    "-rlogin", "-supdup", "-raw", "-serial",
];
const SIMPLE: &[&str] = &[
    "-ssh",
    "-telnet",
    "-rlogin",
    "-supdup",
    "-raw",
    "-serial",
    "-agent",
    "-pagent",
    "-pageant",
    "-noagent",
    "-nopagent",
    "-nopageant",
    "-no-trivial-auth",
    "-share",
    "-noshare",
    "-A",
    "-a",
    "-X",
    "-x",
    "-t",
    "-T",
    "-N",
    "-C",
    "-1",
    "-2",
    "-4",
    "-ipv4",
    "-6",
    "-ipv6",
    "-logoverwrite",
    "-logappend",
    "-ssh-connection",
];
fn own_flags(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Putty => &[
            "-cleanup",
            "-pgpfp",
            "-host-ca",
            "--host-ca",
            "-host_ca",
            "--host_ca",
            "--dark",
            "--light",
            "-help",
            "--help",
        ],
        Tool::Plink => &[
            "-v",
            "-batch",
            "-s",
            "-V",
            "--version",
            "--help",
            "-pgpfp",
            "-shareexists",
            "-sanitise-stdout",
            "-sanitize-stdout",
            "-no-sanitise-stdout",
            "-no-sanitize-stdout",
            "-sanitise-stderr",
            "-sanitize-stderr",
            "-no-sanitise-stderr",
            "-no-sanitize-stderr",
            "-no-antispoof",
        ],
        Tool::Pscp => &[
            "-v",
            "-batch",
            "-V",
            "--version",
            "--help",
            "-h",
            "-?",
            "-pgpfp",
            "-r",
            "-p",
            "-q",
            "-ls",
            "-unsafe",
            "-sftp",
            "-scp",
            "-sanitise-stderr",
            "-no-sanitise-stderr",
        ],
        Tool::Psftp => &[
            "-v",
            "-batch",
            "-V",
            "--version",
            "--help",
            "-h",
            "-?",
            "-pgpfp",
            "-bc",
            "-be",
            "-sanitise-stderr",
            "-no-sanitise-stderr",
        ],
    }
}
fn protocol(name: &str) -> Option<Protocol> {
    Some(match name {
        "ssh" => Protocol::Ssh,
        "telnet" => Protocol::Telnet,
        "rlogin" => Protocol::Rlogin,
        "supdup" => Protocol::Supdup,
        "raw" => Protocol::Raw,
        "serial" => Protocol::Serial,
        _ => return None,
    })
}
/// Whether a saved session has everything needed to connect.
fn complete(p: &Profile) -> bool {
    !p.host.trim().is_empty()
}

impl Cmdline {
    pub fn parse(tool: Tool, args: impl IntoIterator<Item = String>) -> Result<Self> {
        let usage = |text: String| anyhow::Error::new(Usage(text));
        let mut out = Self::default();
        let mut args = args.into_iter();
        let mut only_words = false;
        while let Some(arg) = args.next() {
            if only_words || !arg.starts_with('-') || arg == "-" {
                match tool {
                    Tool::Pscp => {
                        // The options end at the first file
                        only_words = true;
                        out.words.push(arg);
                    }
                    Tool::Plink if out.host.is_some() => {
                        out.words.push(arg);
                        out.words.extend(args.by_ref());
                    }
                    _ if out.host.is_none() => out.host = Some(arg),
                    Tool::Putty if out.words.is_empty() => {
                        // A second word is the port, as in old Telnet clients
                        out.options.push(("-P".into(), arg.clone()));
                        out.words.push(arg);
                    }
                    _ => return Err(usage(format!("unexpected argument \"{arg}\""))),
                }
                continue;
            }
            if arg == "--" {
                only_words = true;
                continue;
            }
            if own_flags(tool).contains(&arg.as_str()) {
                out.flags.insert(arg);
                continue;
            }
            if tool == Tool::Psftp && arg == "-b" {
                let file = args
                    .next()
                    .ok_or_else(|| usage("option \"-b\" requires an argument".into()))?;
                out.batch_file = Some(file);
                continue;
            }
            let files = matches!(tool, Tool::Pscp | Tool::Psftp);
            if files && INTERACTIVE.contains(&arg.as_str()) {
                return Err(usage(format!(
                    "option \"{arg}\" not available in this tool"
                )));
            }
            if arg == "-restrict-acl" || arg == "-restrict_acl" {
                crate::pipe::restrict_process()?;
                continue;
            }
            if WITH_VALUE.contains(&arg.as_str()) {
                let value = args
                    .next()
                    .ok_or_else(|| usage(format!("option \"{arg}\" requires an argument")))?;
                out.options.push((arg, value));
            } else if SIMPLE.contains(&arg.as_str()) {
                out.options.push((arg, String::new()));
            } else {
                return Err(usage(format!("unknown option \"{arg}\"")));
            }
        }
        Ok(out)
    }
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
    /// Whether a session option was given.
    pub fn given(&self, name: &str) -> bool {
        self.options.iter().any(|(o, _)| o == name)
    }
    /// The value of a pair of options such as `-sanitise-stdout` and `-no-sanitise-stdout`.
    pub fn choice(&self, name: &str) -> Option<bool> {
        let other = name.replace("sanitise", "sanitize");
        if self.flag(&format!("-{name}")) || self.flag(&format!("-{other}")) {
            return Some(true);
        }
        let off = self.flag(&format!("-no-{name}")) || self.flag(&format!("-no-{other}"));
        off.then_some(false)
    }
    /// Joins the saved session, the host and the options. The flag tells whether
    /// there is enough to connect.
    pub fn profile(&self, tool: Tool, host: Option<&str>) -> Result<(Profile, bool)> {
        let mut sessions = load_sessions()?;
        let mut p = sessions
            .get(DEFAULT_SESSION)
            .cloned()
            .unwrap_or_else(blank_profile);
        if tool == Tool::Plink
            && let Some(kind) = std::env::var("PLINK_PROTOCOL")
                .ok()
                .and_then(|v| protocol(&v))
        {
            (p.protocol, p.port) = (kind, kind.default_port());
        }
        let mut ready = false;
        if let Some((_, name)) = self.options.iter().rfind(|(o, _)| o == "-load") {
            // PuTTY ignores names that do not exist, but then it would use the wrong settings
            p = sessions
                .remove(name)
                .with_context(|| format!("There is no saved session called \"{name}\""))?;
            ready = complete(&p);
        }
        let loaded = ready;
        let mut port = None;
        for (option, _) in &self.options {
            if let Some(kind) = protocol(option.trim_start_matches('-')) {
                p.protocol = kind;
                port = Some(kind.default_port());
            }
        }
        if let Some(given) = host {
            let mut text = given.trim().to_string();
            if tool == Tool::Putty {
                if let Some(name) = text.strip_prefix('@') {
                    p = sessions
                        .remove(name)
                        .with_context(|| format!("There is no saved session called \"{name}\""))?;
                    let ready = complete(&p);
                    return Ok((p, ready));
                }
                // Addresses that a web browser hands over
                for (scheme, kind) in [("telnet", Protocol::Telnet), ("ssh", Protocol::Ssh)] {
                    let Some(rest) = text.strip_prefix(&format!("{scheme}:")) else {
                        continue;
                    };
                    let rest = rest.trim_start_matches('/');
                    let rest = rest.split('/').next().unwrap_or_default().to_string();
                    p.protocol = kind;
                    port = Some(kind.default_port());
                    text = match split_port(&rest) {
                        Some((host, n)) => {
                            port = Some(n.into());
                            host
                        }
                        None => rest,
                    };
                    break;
                }
            } else if !loaded {
                let (user, name) = match text.rsplit_once('@') {
                    Some((user, name)) => (Some(user.to_string()), name.to_string()),
                    None => (None, text.clone()),
                };
                if let Some(saved) = sessions.remove(&name).filter(complete) {
                    let kind = p.protocol;
                    p = saved;
                    if port.is_some() {
                        p.protocol = kind;
                    }
                    if let Some(user) = user {
                        p.user = user;
                    }
                    text.clear();
                }
            }
            if tool == Tool::Plink
                && let Some((prefix, rest)) = text.split_once(',')
            {
                p.protocol = protocol(prefix)
                    .with_context(|| format!("unrecognised protocol prefix '{prefix}'"))?;
                port = Some(p.protocol.default_port());
                text = rest.to_string();
            }
            if !text.is_empty() {
                p.host = text;
                p.split_host();
            }
            ready = complete(&p);
        }
        if let Some(port) = port {
            p.port = port;
        }
        for (option, value) in &self.options {
            apply(&mut p, option, value)?;
        }
        if !p.connect_to.is_empty() || p.options.no_shell {
            p.options.no_pty = true;
        }
        Ok((p, ready))
    }
}
fn apply(p: &mut Profile, option: &str, value: &str) -> Result<()> {
    let o = &mut p.options;
    let forward = |kind: char| -> Result<String> {
        if kind == 'D' {
            return Ok(format!("D{value}"));
        }
        // The destination is the last pair of fields, and an IPv6 address has brackets
        let mut colons = vec![];
        let mut depth = 0;
        for (i, c) in value.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                ':' if depth == 0 => colons.push(i),
                _ => {}
            }
        }
        if colons.len() < 2 && kind == 'R' {
            // Without a destination the server gets a SOCKS proxy
            return Ok(format!("R{value}"));
        }
        ensure!(
            colons.len() >= 2,
            "-{kind} expects at least two colons in its argument"
        );
        let at = colons[colons.len() - 2];
        Ok(format!("{kind}{}={}", &value[..at], &value[at + 1..]))
    };
    let ssh_only = |p: &Profile| {
        ensure!(
            p.protocol == Protocol::Ssh,
            "the {option} option can only be used with the SSH protocol"
        );
        Ok(())
    };
    match option {
        "-load" | "-ssh" | "-telnet" | "-rlogin" | "-supdup" | "-raw" | "-serial" | "-2" => {}
        "-1" => bail!("SSH protocol 1 is not supported: it has been insecure for many years"),
        "-ssh-connection" => bail!("the bare ssh-connection protocol is not supported"),
        "-l" => p.user = value.into(),
        "-loghost" => o.logical_host = value.into(),
        "-preconnectcommand" => o.pre_command = value.into(),
        "-hostkey" => {
            ensure!(
                ssh::valid_accept_entry(value),
                "'{value}' is not a valid format for a manual host key specification"
            );
            o.accept_keys.push(value.into());
        }
        "-P" => {
            p.port = value
                .parse()
                .ok()
                .with_context(|| format!("\"{value}\" is not a valid port"))?;
        }
        "-pw" => {
            ssh_only(p)?;
            p.password = zeroize::Zeroizing::new(value.into());
        }
        "-pwfile" => {
            ssh_only(p)?;
            let text = zeroize::Zeroizing::new(
                std::fs::read_to_string(value)
                    .with_context(|| format!("unable to open password file '{value}'"))?,
            );
            let line = text.lines().next().unwrap_or_default();
            p.password = zeroize::Zeroizing::new(line.into());
        }
        "-i" => p.key = value.into(),
        "-cert" => o.certificate = value.into(),
        "-sessionlog" => (o.log, o.logfile) = (2, value.into()),
        "-sshlog" => (o.log, o.logfile) = (3, value.into()),
        "-sshrawlog" => (o.log, o.logfile) = (4, value.into()),
        "-logoverwrite" => o.log_mode = 0,
        "-logappend" => o.log_mode = 1,
        "-proxycmd" => (o.proxy, o.proxy_command) = (crate::net::LOCAL, value.into()),
        "-m" => {
            o.command = std::fs::read_to_string(value)
                .with_context(|| format!("unable to open command file \"{value}\""))?
                .replace("\r\n", "\n");
            o.no_pty = true;
        }
        "-L" | "-R" | "-D" => {
            let text = forward(option.chars().nth(1).unwrap())?;
            ssh::Tunnel::parse(&text)?;
            o.tunnels.push(text);
        }
        "-nc" => {
            ensure!(
                split_port(value).is_some(),
                "-nc expects argument of form 'host:port'"
            );
            p.connect_to = value.into();
        }
        "-sercfg" => {
            ensure!(
                p.protocol == Protocol::Serial,
                "the -sercfg option can only be used with the serial protocol"
            );
            for item in value.split(',') {
                match item {
                    "1" | "1.5" | "2" => o.stop_bits = item.into(),
                    "5" | "6" | "7" | "8" => o.data_bits = item.parse()?,
                    "n" => o.parity = 0,
                    "o" => o.parity = 1,
                    "e" => o.parity = 2,
                    "m" => o.parity = 3,
                    "s" => o.parity = 4,
                    "N" => o.flow = 0,
                    "X" => o.flow = 1,
                    "R" => o.flow = 2,
                    "D" => o.flow = 3,
                    _ => {
                        p.port =
                            item.parse().ok().filter(|n| *n > 0).with_context(|| {
                                format!("Unrecognised suboption \"-sercfg {item}\"")
                            })?
                    }
                }
            }
        }
        "-agent" | "-pagent" | "-pageant" => p.agent = true,
        "-noagent" | "-nopagent" | "-nopageant" => p.agent = false,
        "-no-trivial-auth" => o.no_trivial = true,
        "-share" => o.share = true,
        "-noshare" => o.share = false,
        "-A" => o.agent_forward = true,
        "-a" => o.agent_forward = false,
        "-X" => o.x11 = true,
        "-x" => o.x11 = false,
        "-t" => o.no_pty = false,
        "-T" => o.no_pty = true,
        "-N" => o.no_shell = true,
        "-C" => o.compression = true,
        "-4" | "-ipv4" => o.family = 1,
        "-6" | "-ipv6" => o.family = 2,
        _ => bail!("unknown option \"{option}\""),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(tool: Tool, line: &str) -> Result<Cmdline> {
        Cmdline::parse(tool, line.split(' ').map(String::from))
    }
    fn options(line: &str) -> Result<Profile> {
        let c = parse(Tool::Plink, line)?;
        let mut p = blank_profile();
        for (option, value) in &c.options {
            if let Some(kind) = protocol(option.trim_start_matches('-')) {
                p.protocol = kind;
            }
            apply(&mut p, option, value)?;
        }
        Ok(p)
    }
    #[test]
    fn words_and_options() {
        let c = parse(Tool::Plink, "-batch -P 2222 me@host -t ls -l /tmp").unwrap();
        assert_eq!(c.host.as_deref(), Some("me@host"));
        assert_eq!(c.words, ["ls", "-l", "/tmp"]);
        assert!(c.flag("-batch"));
        let c = parse(Tool::Pscp, "-r -P 22 a.txt -x host:").unwrap();
        assert_eq!(c.words, ["a.txt", "-x", "host:"]);
        assert!(parse(Tool::Pscp, "-L 1:a:2 x y").is_err());
        assert!(parse(Tool::Plink, "-P").is_err());
        assert!(parse(Tool::Plink, "-what host").is_err());
        let c = parse(Tool::Putty, "-telnet host 24").unwrap();
        assert_eq!(c.options.last().unwrap().1, "24");
        let c = parse(Tool::Plink, "-no-sanitize-stdout h").unwrap();
        assert_eq!(c.choice("sanitise-stdout"), Some(false));
        assert_eq!(c.choice("sanitise-stderr"), None);
    }
    #[test]
    fn values() -> Result<()> {
        let p = options("-L 8080:web:80 -L 127.0.0.1:81:[::1]:82 -D 1080 -R 9000:db:5432 -X h")?;
        assert_eq!(
            p.options.tunnels,
            [
                "L8080=web:80",
                "L127.0.0.1:81=[::1]:82",
                "D1080",
                "R9000=db:5432"
            ]
        );
        assert!(p.options.x11);
        assert!(options("-L 80:web h").is_err());
        assert!(options("-1 h").is_err());
        assert!(options("-telnet -pw x h").is_err());
        let p = options("-serial -sercfg 115200,7,e,2,R COM3")?;
        let o = &p.options;
        assert_eq!(
            (p.port, o.data_bits, o.parity, o.stop_bits.as_str(), o.flow),
            (115200, 7, 2, "2", 2)
        );
        assert!(options("-serial -sercfg q COM3").is_err());
        Ok(())
    }
}
