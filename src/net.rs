//! Network connections, direct or through a proxy.
use crate::{Profile, Protocol, ssh, transport::Front};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{Duration, timeout},
};

pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

pub const NO_PROXY: u8 = 0;
const SOCKS5: u8 = 1;
const SOCKS4: u8 = 2;
const HTTP: u8 = 3;
const SSH_FORWARD: u8 = 4;
const SSH_SUBSYSTEM: u8 = 6;
pub const LOCAL: u8 = 7;
const TELNET: u8 = 8;

async fn lookup(p: &Profile, host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let found: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("Host does not exist: {host}"))?
        .filter(|a| match p.options.family {
            1 => a.is_ipv4(),
            2 => a.is_ipv6(),
            _ => true,
        })
        .collect();
    ensure!(
        !found.is_empty(),
        "Host has no address of the chosen type: {host}"
    );
    Ok(found)
}

/// Rlogin servers expect the connection to come from a privileged port.
async fn dial(address: SocketAddr, privileged: bool) -> std::io::Result<TcpStream> {
    if privileged {
        for port in (512..1024).rev() {
            let socket = match address {
                SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
                SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
            };
            let any = match address {
                SocketAddr::V4(_) => SocketAddr::from(([0, 0, 0, 0], port)),
                SocketAddr::V6(_) => SocketAddr::from(([0u16; 8], port)),
            };
            if socket.bind(any).is_err() {
                continue;
            }
            match socket.connect(address).await {
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                other => return other,
            }
        }
    }
    TcpStream::connect(address).await
}

async fn direct(p: &Profile, host: &str, port: u16, front: &dyn Front) -> Result<TcpStream> {
    front.event(&format!("Looking up host \"{host}\""));
    let mut last = None;
    for address in lookup(p, host, port).await? {
        front.event(&format!("Connecting to {} port {port}", address.ip()));
        let rlogin = p.protocol == Protocol::Rlogin;
        match timeout(Duration::from_secs(15), dial(address, rlogin)).await {
            Ok(Ok(socket)) => {
                socket.set_nodelay(p.options.nodelay)?;
                let options = socket2::SockRef::from(&socket);
                options.set_keepalive(p.options.tcp_keepalive)?;
                if rlogin {
                    options.set_out_of_band_inline(true)?;
                }
                front.event(&format!("Connected to {}", address.ip()));
                return Ok(socket);
            }
            Ok(Err(e)) => last = Some(anyhow::Error::from(e)),
            Err(_) => last = Some(anyhow::anyhow!("Connection timed out")),
        }
        if let Some(e) = &last {
            front.event(&format!("Failed to connect to {}: {e}", address.ip()));
        }
    }
    Err(last.unwrap()).with_context(|| format!("Could not connect to {host} port {port}"))
}

fn is_local(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Matches the exclusion list, where `*` is allowed at the start or the end.
fn excluded(list: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    list.split([',', ' ', ';'])
        .filter(|s| !s.is_empty())
        .any(|rule| {
            let rule = rule.to_ascii_lowercase();
            if let Some(end) = rule.strip_prefix('*') {
                host.ends_with(end)
            } else if let Some(start) = rule.strip_suffix('*') {
                host.starts_with(start)
            } else {
                host == rule
            }
        })
}

/// Fills in a proxy command: `%host`, `%port`, `%user`, `%pass`, `%proxyhost`,
/// `%proxyport`, `%%` and the usual backslash escapes.
fn expand(p: &Profile, host: &str, port: u16, escapes: bool) -> Vec<u8> {
    let o = &p.options;
    let mut out = vec![];
    let mut rest = o.proxy_command.as_str();
    let fields = [
        ("proxyhost", o.proxy_host.clone()),
        ("proxyport", o.proxy_port.to_string()),
        ("host", host.to_string()),
        ("port", port.to_string()),
        ("user", o.proxy_user.clone()),
        ("pass", o.proxy_password.clone()),
        ("%", "%".into()),
    ];
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '%' {
            let field = fields.iter().find(|(name, _)| {
                rest.get(..name.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            });
            if let Some((name, value)) = field {
                out.extend(value.as_bytes());
                rest = &rest[name.len()..];
                continue;
            }
        }
        if c == '\\' && escapes {
            let Some(e) = rest.chars().next() else {
                out.push(b'\\');
                break;
            };
            rest = &rest[e.len_utf8()..];
            match e {
                'n' => out.push(b'\n'),
                'r' => out.push(b'\r'),
                't' => out.push(b'\t'),
                'x' | 'X' => {
                    let n = rest
                        .bytes()
                        .take(2)
                        .take_while(u8::is_ascii_hexdigit)
                        .count();
                    out.push(u8::from_str_radix(&rest[..n], 16).unwrap_or(0));
                    rest = &rest[n..];
                }
                '\\' | '%' => out.push(e as u8),
                _ => out.extend(format!("\\{e}").bytes()),
            }
            continue;
        }
        out.extend(c.to_string().as_bytes());
    }
    out
}

struct Credentials {
    user: String,
    password: zeroize::Zeroizing<String>,
}
async fn ask(p: &Profile, front: &Arc<dyn Front>) -> Result<Credentials> {
    let user = if p.options.proxy_user.is_empty() {
        front.prompt("Proxy username: ", true).await?.to_string()
    } else {
        p.options.proxy_user.clone()
    };
    let password = if p.options.proxy_password.is_empty() {
        front.prompt("Proxy password: ", false).await?
    } else {
        zeroize::Zeroizing::new(p.options.proxy_password.clone())
    };
    Ok(Credentials { user, password })
}

async fn http(p: &Profile, host: &str, port: u16, front: &Arc<dyn Front>) -> Result<Stream> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut login = if p.options.proxy_user.is_empty() {
        None
    } else {
        Some(ask(p, front).await?)
    };
    for attempt in 0..3 {
        let o = &p.options;
        let mut s = direct(p, &o.proxy_host, o.proxy_port, &**front).await?;
        let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
        if let Some(c) = &login {
            let text = zeroize::Zeroizing::new(format!("{}:{}", c.user, *c.password));
            let code = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
            request += &format!("Proxy-Authorization: Basic {code}\r\n");
        }
        s.write_all((request + "\r\n").as_bytes()).await?;
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") && !head.ends_with(b"\n\n") {
            ensure!(head.len() < 65536, "HTTP proxy response too long");
            head.push(
                s.read_u8()
                    .await
                    .context("HTTP proxy closed the connection")?,
            );
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let line = head.lines().next().unwrap_or_default().to_string();
        match line.split_whitespace().nth(1) {
            Some(code) if code.starts_with('2') => return Ok(Box::new(s)),
            Some("407") if attempt < 2 => {
                ensure!(
                    head.to_ascii_lowercase()
                        .lines()
                        .any(|l| l.starts_with("proxy-authenticate:") && l.contains("basic")),
                    "The HTTP proxy asks for an authentication method that is not supported."
                );
                let mut retry = p.clone();
                if login.is_some() {
                    retry.options.proxy_password.clear();
                }
                login = Some(ask(&retry, front).await?);
            }
            _ => bail!("HTTP proxy error: {line}"),
        }
    }
    bail!("The HTTP proxy rejected the login.")
}

async fn socks4(p: &Profile, host: &str, port: u16, front: &Arc<dyn Front>) -> Result<Stream> {
    let o = &p.options;
    let mut request = vec![4, 1];
    request.extend(port.to_be_bytes());
    let literal = host.parse::<std::net::Ipv4Addr>().ok();
    let by_name = literal.is_none() && o.proxy_dns == 2;
    if by_name {
        request.extend([0, 0, 0, 1]);
    } else {
        let mut p = p.clone();
        p.options.family = 1;
        let ip = lookup(&p, host, port).await?[0].ip();
        let std::net::IpAddr::V4(ip) = ip else {
            bail!("SOCKS 4 only supports IPv4")
        };
        request.extend(ip.octets());
    }
    request.extend(o.proxy_user.as_bytes());
    request.push(0);
    if by_name {
        request.extend(host.as_bytes());
        request.push(0);
    }
    let mut s = direct(p, &o.proxy_host, o.proxy_port, &**front).await?;
    s.write_all(&request).await?;
    let mut reply = [0; 8];
    s.read_exact(&mut reply).await?;
    match reply[1] {
        90 => Ok(Box::new(s)),
        92 | 93 => bail!("The SOCKS 4 server could not verify the user"),
        _ => bail!("The SOCKS 4 server rejected the connection"),
    }
}

async fn socks5(p: &Profile, host: &str, port: u16, front: &Arc<dyn Front>) -> Result<Stream> {
    let o = &p.options;
    let mut s = direct(p, &o.proxy_host, o.proxy_port, &**front).await?;
    s.write_all(&[5, 2, 0, 2]).await?;
    let mut reply = [0; 2];
    s.read_exact(&mut reply).await?;
    ensure!(reply[0] == 5, "The proxy does not speak SOCKS 5");
    match reply[1] {
        0 => {}
        2 => {
            let c = ask(p, front).await?;
            ensure!(
                c.user.len() < 256 && c.password.len() < 256,
                "The proxy user name or password is too long"
            );
            let mut m = zeroize::Zeroizing::new(vec![1, c.user.len() as u8]);
            m.extend(c.user.as_bytes());
            m.push(c.password.len() as u8);
            m.extend(c.password.as_bytes());
            s.write_all(&m).await?;
            s.read_exact(&mut reply).await?;
            ensure!(reply[1] == 0, "The SOCKS 5 proxy rejected the login");
        }
        _ => bail!("The SOCKS 5 proxy accepts no supported authentication method"),
    }
    let mut m = vec![5, 1, 0];
    let literal = host.parse::<std::net::IpAddr>().ok();
    let ip = match literal {
        None if o.proxy_dns == 0 => Some(lookup(p, host, port).await?[0].ip()),
        other => other,
    };
    match ip {
        Some(std::net::IpAddr::V4(ip)) => {
            m.push(1);
            m.extend(ip.octets())
        }
        Some(std::net::IpAddr::V6(ip)) => {
            m.push(4);
            m.extend(ip.octets())
        }
        None => {
            ensure!(host.len() < 256, "Host name too long");
            m.extend([3, host.len() as u8]);
            m.extend(host.as_bytes())
        }
    }
    m.extend(port.to_be_bytes());
    s.write_all(&m).await?;
    let mut head = [0; 4];
    s.read_exact(&mut head).await?;
    ensure!(
        head[1] == 0,
        "SOCKS 5 proxy: {}",
        match head[1] {
            1 => "general failure",
            2 => "connection not allowed by the rules",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "TTL expired",
            7 => "command not supported",
            8 => "address type not supported",
            _ => "unknown error",
        }
    );
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => s.read_u8().await? as usize,
        _ => bail!("Unexpected SOCKS 5 reply"),
    };
    s.read_exact(&mut vec![0; skip + 2]).await?;
    Ok(Box::new(s))
}

/// Starts a program through the Windows command-line rules, without a shell.
pub fn command(line: &str) -> Result<tokio::process::Command> {
    let line = line.trim();
    let (program, rest) = match line.strip_prefix('"') {
        Some(s) => s.split_once('"').context("Unbalanced quotes in command")?,
        None => line.split_once(' ').unwrap_or((line, "")),
    };
    ensure!(!program.is_empty(), "No command given");
    let mut c = tokio::process::Command::new(program);
    c.raw_arg(rest.trim_start())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    Ok(c)
}

async fn local(p: &Profile, host: &str, port: u16, front: &Arc<dyn Front>) -> Result<Stream> {
    use std::process::Stdio;
    let line = String::from_utf8(expand(p, host, port, false))?;
    front.event(&format!("Starting local proxy command: {line}"));
    let mut child = command(&line)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start the local proxy command")?;
    let io = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
    let mut errors = child.stderr.take().unwrap();
    let front = front.clone();
    let show = p.options.proxy_log != 0;
    tokio::spawn(async move {
        let mut buf = [0; 1024];
        while let Ok(n) = errors.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            front.event(&format!("proxy: {}", text.trim_end()));
            if show {
                front.show(&text);
            }
        }
        let _ = child.wait().await;
    });
    Ok(Box::new(io))
}

/// Whether the connection to `host` goes through the configured proxy.
fn proxied(p: &Profile, host: &str) -> bool {
    let o = &p.options;
    o.proxy != NO_PROXY && (o.proxy_local || !is_local(host)) && !excluded(&o.proxy_exclude, host)
}

pub async fn open(p: &Profile, host: &str, port: u16, front: &Arc<dyn Front>) -> Result<Stream> {
    if !proxied(p, host) {
        return Ok(Box::new(direct(p, host, port, &**front).await?));
    }
    let o = &p.options;
    let kind = [
        "none",
        "SOCKS 5",
        "SOCKS 4",
        "HTTP",
        "SSH port forwarding",
        "SSH command",
        "SSH subsystem",
        "local",
        "Telnet",
    ];
    let name = kind.get(o.proxy as usize).copied().unwrap_or("unknown");
    let text = format!("Connecting to {host} port {port} through the {name} proxy");
    front.event(&text);
    if o.proxy_log != 0 {
        front.show(&format!("{text}\r\n"));
    }
    match o.proxy {
        SOCKS5 => socks5(p, host, port, front).await,
        SOCKS4 => socks4(p, host, port, front).await,
        HTTP => http(p, host, port, front).await,
        SSH_FORWARD..=SSH_SUBSYSTEM => {
            let line = String::from_utf8(expand(p, host, port, false))?;
            Box::pin(ssh::proxy(p, host, port, line, front)).await
        }
        LOCAL => local(p, host, port, front).await,
        TELNET => {
            let mut p = p.clone();
            if p.options
                .proxy_command
                .to_ascii_lowercase()
                .contains("%pass")
                && p.options.proxy_password.is_empty()
            {
                let c = ask(&p, front).await?;
                p.options.proxy_user = c.user;
                p.options.proxy_password = c.password.to_string();
            }
            let o = &p.options;
            let mut s = direct(&p, &o.proxy_host, o.proxy_port, &**front).await?;
            s.write_all(&expand(&p, host, port, true)).await?;
            Ok(Box::new(s))
        }
        _ => bail!("Unknown proxy type"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Silent;
    fn profile(kind: u8, port: u16) -> Profile {
        let mut p = Profile::default();
        p.options.proxy = kind;
        p.options.proxy_host = "127.0.0.1".into();
        p.options.proxy_port = port;
        p.options.proxy_local = true;
        p.options.proxy_user = "me".into();
        p.options.proxy_password = "pw".into();
        p
    }
    /// Plays one side of a proxy: expects `reads` and answers with `writes`.
    async fn play(kind: u8, script: Vec<(Vec<u8>, Vec<u8>)>) -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            for (expected, answer) in script {
                let mut got = vec![0; expected.len()];
                s.read_exact(&mut got).await.unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&got),
                    String::from_utf8_lossy(&expected)
                );
                s.write_all(&answer).await.unwrap();
            }
            s.write_all(b"hello").await.unwrap();
        });
        let front: Arc<dyn Front> = Arc::new(Silent);
        let mut s = open(&profile(kind, port), "vm.example", 22, &front).await?;
        let mut got = [0; 5];
        s.read_exact(&mut got).await?;
        assert_eq!(&got, b"hello");
        server.await?;
        Ok(())
    }
    #[tokio::test]
    async fn proxy_protocols() -> Result<()> {
        play(
            SOCKS5,
            vec![
                (vec![5, 2, 0, 2], vec![5, 2]),
                (b"\x01\x02me\x02pw".to_vec(), vec![1, 0]),
                (
                    b"\x05\x01\x00\x03\x0avm.example\x00\x16".to_vec(),
                    vec![5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
                ),
            ],
        )
        .await?;
        play(
            HTTP,
            vec![(
                b"CONNECT vm.example:22 HTTP/1.1\r\nHost: vm.example:22\r\nProxy-Authorization: Basic bWU6cHc=\r\n\r\n".to_vec(),
                b"HTTP/1.1 200 OK\r\nVia: x\r\n\r\n".to_vec(),
            )],
        )
        .await?;
        play(TELNET, vec![(b"connect vm.example 22\n".to_vec(), vec![])]).await
    }
    #[tokio::test]
    async fn socks4_by_name() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = profile(SOCKS4, listener.local_addr()?.port());
        p.options.proxy_dns = 2;
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let expected = b"\x04\x01\x00\x16\0\0\0\x01me\0vm.example\0";
            let mut got = vec![0; expected.len()];
            s.read_exact(&mut got).await.unwrap();
            assert_eq!(got, expected);
            s.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await.unwrap();
        });
        let front: Arc<dyn Front> = Arc::new(Silent);
        open(&p, "vm.example", 22, &front).await?;
        server.await?;
        Ok(())
    }
    #[test]
    fn exclusions_and_escapes() {
        assert!(excluded("*.local, 10.0.*", "NAS.local"));
        assert!(excluded("*.local, 10.0.*", "10.0.3.4"));
        assert!(!excluded("*.local, 10.0.*", "example.com"));
        let mut p = profile(TELNET, 1);
        p.options.proxy_command = r"a %HOST:%port %% %proxyhost \x41\r\n\\".into();
        assert_eq!(expand(&p, "h", 5, true), b"a h:5 % 127.0.0.1 A\r\n\\");
        p.options.proxy_command = r"C:\new\tool %host".into();
        assert_eq!(expand(&p, "h", 5, false), br"C:\new\tool h");
    }
}
