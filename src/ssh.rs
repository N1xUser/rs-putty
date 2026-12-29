//! SSH connections: algorithms, host keys, login, forwarding and the main channel.
use crate::{
    DEFAULT_SESSION, Options, Profile, Protocol, config_dir, gssapi, keygen, load_sessions,
    net::{self, Stream},
    plugin::Plugin,
    share,
    transport::{Emit, Front, Input, Output, Special, Trust},
};
use anyhow::{Context, Result, bail, ensure};
use russh::{
    ChannelMsg, MethodKind, MethodSet, Pty, Sig, cipher,
    client::{
        self, AuthResult, ChannelOpenHandle, DisconnectReason, KeyboardInteractiveAuthResponse, Msg,
    },
    compression, kex,
    keys::{
        self, Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
        agent::{AgentIdentity, client::AgentClient},
    },
    mac,
};
use serde::{Deserialize, Serialize};
use ssh_key::EcdsaCurve;
use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc::UnboundedReceiver},
    task::AbortHandle,
    time::timeout,
};
use zeroize::Zeroizing;

/// Marks the point in a preference list below which the user is warned.
pub const WARN: &str = "WARN";
pub const WARN_LABEL: &str = "-- warn below here --";
/// Identifier used in saved sessions and the text shown in the panels.
pub type Names = &'static [(&'static str, &'static str)];
pub const KEX: Names = &[
    ("mlkem-curve25519", "ML-KEM / Curve25519 hybrid kex"),
    ("ntru-curve25519", "NTRU Prime / Curve25519 hybrid kex"),
    ("mlkem-nist", "ML-KEM / NIST ECDH hybrid kex"),
    ("ecdh", "ECDH key exchange"),
    ("dh-gex", "Diffie-Hellman group exchange"),
    ("dh-group18", "Diffie-Hellman group 18 (8192-bit)"),
    ("dh-group17", "Diffie-Hellman group 17 (6144-bit)"),
    ("dh-group16", "Diffie-Hellman group 16 (4096-bit)"),
    ("dh-group15", "Diffie-Hellman group 15 (3072-bit)"),
    ("dh-group14", "Diffie-Hellman group 14 (2048-bit)"),
    (WARN, WARN_LABEL),
    ("dh-group1", "Diffie-Hellman group 1 (1024-bit)"),
];
pub const HOST_KEYS: Names = &[
    ("ed25519", "Ed25519"),
    ("ecdsa", "ECDSA"),
    ("mldsa", "ML-DSA + ECC hybrid"),
    ("rsa", "RSA"),
    (WARN, WARN_LABEL),
    ("dsa", "DSA"),
];
pub const CIPHERS: Names = &[
    ("aes", "AES (CTR, CBC)"),
    ("chacha20", "ChaCha20"),
    ("aes-gcm", "AES-GCM"),
    (WARN, WARN_LABEL),
    ("3des", "Triple-DES"),
];
pub fn default_order(names: Names) -> Vec<String> {
    names.iter().map(|(id, _)| id.to_string()).collect()
}
/// Drops unknown entries of a saved list and adds the ones it lacks.
pub fn complete_order(saved: &[String], names: Names) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for id in saved {
        if names.iter().any(|(n, _)| n == id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    for (i, (id, _)) in names.iter().enumerate() {
        if !out.iter().any(|o| o == id) {
            // Keep the default side of the warning line for new algorithms
            let warn = names.iter().position(|(n, _)| *n == WARN).unwrap();
            let at = out.iter().position(|o| o == WARN);
            match at {
                Some(at) if i < warn => out.insert(at, id.to_string()),
                _ => out.push(id.to_string()),
            }
        }
    }
    out
}

fn kex_group(id: &str) -> &'static [kex::Name] {
    match id {
        "mlkem-curve25519" => &[kex::MLKEM768X25519_SHA256],
        "ntru-curve25519" => &[
            kex::SNTRUP761X25519_SHA512,
            kex::SNTRUP761X25519_SHA512_OPENSSH,
        ],
        "mlkem-nist" => &[kex::MLKEM768NISTP256_SHA256, kex::MLKEM1024NISTP384_SHA384],
        "ecdh" => &[
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::ECDH_SHA2_NISTP256,
            kex::ECDH_SHA2_NISTP384,
            kex::ECDH_SHA2_NISTP521,
        ],
        "dh-gex" => &[kex::DH_GEX_SHA256, kex::DH_GEX_SHA1],
        "dh-group18" => &[kex::DH_G18_SHA512],
        "dh-group17" => &[kex::DH_G17_SHA512],
        "dh-group16" => &[kex::DH_G16_SHA512],
        "dh-group15" => &[kex::DH_G15_SHA512],
        "dh-group14" => &[kex::DH_G14_SHA256, kex::DH_G14_SHA1],
        "dh-group1" => &[kex::DH_G1_SHA1],
        _ => &[],
    }
}
fn cipher_group(id: &str) -> &'static [cipher::Name] {
    match id {
        "aes" => &[
            cipher::AES_256_CTR,
            cipher::AES_256_CBC,
            cipher::AES_192_CTR,
            cipher::AES_192_CBC,
            cipher::AES_128_CTR,
            cipher::AES_128_CBC,
        ],
        "chacha20" => &[cipher::CHACHA20_POLY1305],
        "aes-gcm" => &[cipher::AES_256_GCM, cipher::AES_128_GCM],
        "3des" => &[cipher::TRIPLE_DES_CBC],
        _ => &[],
    }
}
fn host_key_group(id: &str) -> Vec<Algorithm> {
    let ecdsa = |curve| Algorithm::Ecdsa { curve };
    let rsa = |hash| Algorithm::Rsa { hash };
    match id {
        "ed25519" => vec![Algorithm::Ed25519],
        "ecdsa" => vec![
            ecdsa(EcdsaCurve::NistP256),
            ecdsa(EcdsaCurve::NistP384),
            ecdsa(EcdsaCurve::NistP521),
        ],
        "mldsa" => vec![Algorithm::MlDsa44Ed25519, Algorithm::MlDsa87P384],
        "rsa" => vec![
            rsa(Some(HashAlg::Sha512)),
            rsa(Some(HashAlg::Sha256)),
            rsa(None),
        ],
        "dsa" => vec![Algorithm::Dsa],
        _ => vec![],
    }
}
/// The algorithms offered to the server, in the order chosen by the user.
fn preferred(o: &Options, known: &[PublicKey], authorities: bool) -> russh::Preferred {
    let order = |list: &[String], names| complete_order(list, names);
    let mut kex: Vec<kex::Name> = order(&o.kex, KEX)
        .iter()
        .flat_map(|id| kex_group(id).iter().copied())
        .collect();
    kex.extend([
        kex::EXTENSION_SUPPORT_AS_CLIENT,
        kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    ]);
    let mut key: Vec<Algorithm> = order(&o.host_key_order, HOST_KEYS)
        .iter()
        .flat_map(|id| host_key_group(id))
        .collect();
    if o.prefer_known {
        // A stable sort keeps the chosen order inside each half
        key.sort_by_key(|a| !known.iter().any(|k| same_algorithm(&k.algorithm(), a)));
    }
    let mut compression = vec![compression::NONE];
    if o.compression {
        compression = vec![
            compression::ZLIB_LEGACY,
            compression::ZLIB,
            compression::NONE,
        ];
    }
    russh::Preferred {
        kex: kex.into(),
        host_key_certificates: if authorities {
            key.clone().into()
        } else {
            Cow::Borrowed(&[][..])
        },
        key: key.into(),
        cipher: order(&o.ciphers, CIPHERS)
            .iter()
            .flat_map(|id| cipher_group(id).iter().copied())
            .collect::<Vec<_>>()
            .into(),
        mac: vec![
            mac::HMAC_SHA256_ETM,
            mac::HMAC_SHA512_ETM,
            mac::HMAC_SHA256,
            mac::HMAC_SHA512,
            mac::HMAC_SHA1_ETM,
            mac::HMAC_SHA1,
        ]
        .into(),
        compression: compression.into(),
    }
}
fn same_algorithm(a: &Algorithm, b: &Algorithm) -> bool {
    matches!((a, b), (Algorithm::Rsa { .. }, Algorithm::Rsa { .. })) || a == b
}
/// Whether an entry sits below the warning line of its list.
fn below_warning(list: &[String], names: Names, matches: impl Fn(&str) -> bool) -> bool {
    complete_order(list, names)
        .iter()
        .skip_while(|id| *id != WARN)
        .any(|id| matches(id))
}
/// Reads sizes such as `100K`, `2M` or `1G`.
fn parse_size(text: &str) -> Result<usize> {
    let text = text.trim();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match text[digits.len()..].to_ascii_uppercase().as_str() {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        _ => bail!("Invalid amount of data: {text}"),
    };
    if digits.is_empty() {
        return Ok(0);
    }
    let value: usize = digits.trim().parse().context("Invalid amount of data")?;
    Ok(value.saturating_mul(1 << unit))
}
fn limits(o: &Options) -> Result<russh::Limits> {
    const MOST: usize = 1 << 30;
    let data = match parse_size(&o.rekey_data)? {
        0 => MOST,
        n => n.clamp(1 << 16, MOST),
    };
    let time = match o.rekey_minutes {
        0 => Duration::from_secs(10 * 365 * 86400),
        n => Duration::from_secs(u64::from(n) * 60),
    };
    Ok(russh::Limits::new(data, data, time))
}

/// A certification authority trusted to sign host keys.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Authority {
    pub name: String,
    pub key: String,
    /// Which hosts it may sign for, such as `*.example.com && !port:2222`.
    pub hosts: String,
}
pub fn load_authorities() -> Result<Vec<Authority>> {
    let path = config_dir()?.join("host_cas.json");
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}
pub fn save_authorities(list: &[Authority]) -> Result<()> {
    crate::write_file(
        &config_dir()?.join("host_cas.json"),
        &serde_json::to_vec_pretty(list)?,
    )
}
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', rest @ ..] => (0..=text.len()).any(|i| wildcard(rest, &text[i..])),
        [b'?', rest @ ..] => !text.is_empty() && wildcard(rest, &text[1..]),
        [c, rest @ ..] => text.first() == Some(c) && wildcard(rest, &text[1..]),
    }
}
/// Evaluates a host expression with `&&`, `||`, `!`, brackets, wildcards and `port:`.
pub fn host_matches(expression: &str, host: &str, port: u16) -> Result<bool> {
    struct Parser<'a> {
        rest: &'a str,
        host: String,
        port: u16,
    }
    impl Parser<'_> {
        fn eat(&mut self, token: &str) -> bool {
            self.rest = self.rest.trim_start();
            let found = self.rest.starts_with(token);
            if found {
                self.rest = &self.rest[token.len()..];
            }
            found
        }
        fn or(&mut self, depth: usize) -> Result<bool> {
            let mut value = self.and(depth)?;
            while self.eat("||") {
                value |= self.and(depth)?;
            }
            Ok(value)
        }
        fn and(&mut self, depth: usize) -> Result<bool> {
            let mut value = self.atom(depth)?;
            while self.eat("&&") {
                value &= self.atom(depth)?;
            }
            Ok(value)
        }
        fn atom(&mut self, depth: usize) -> Result<bool> {
            ensure!(depth < 64, "Host expression too complex");
            if self.eat("!") {
                return Ok(!self.atom(depth + 1)?);
            }
            if self.eat("(") {
                let value = self.or(depth + 1)?;
                ensure!(self.eat(")"), "Missing ')' in the host expression");
                return Ok(value);
            }
            self.rest = self.rest.trim_start();
            let end = self
                .rest
                .find(|c: char| c.is_whitespace() || "()&|!".contains(c))
                .unwrap_or(self.rest.len());
            let word = self.rest[..end].to_ascii_lowercase();
            ensure!(!word.is_empty(), "Incomplete host expression");
            self.rest = &self.rest[end..];
            if let Some(range) = word.strip_prefix("port:") {
                let (from, to) = range.split_once('-').unwrap_or((range, range));
                let from: u16 = from.parse().context("Invalid port in host expression")?;
                let to: u16 = to.parse().context("Invalid port in host expression")?;
                return Ok((from..=to).contains(&self.port));
            }
            Ok(wildcard(word.as_bytes(), self.host.as_bytes()))
        }
    }
    let mut p = Parser {
        rest: expression,
        host: host.to_ascii_lowercase(),
        port,
    };
    let value = p.or(0)?;
    ensure!(
        p.rest.trim().is_empty(),
        "Unexpected text in the host expression"
    );
    Ok(value)
}

/// The host part of a `known_hosts` line.
fn host_entry(host: &str, port: u16) -> String {
    if port == 22 {
        host.into()
    } else {
        format!("[{host}]:{port}")
    }
}
/// Replaces the saved key of the same type, or adds a new one.
fn remember(path: &Path, host: &str, port: u16, key: &PublicKey) -> Result<()> {
    let old: Vec<usize> = if path.try_exists()? {
        keys::known_hosts::known_host_keys_path(host, port, path)?
            .into_iter()
            .filter(|(_, k)| same_algorithm(&k.algorithm(), &key.algorithm()))
            .map(|(line, _)| line)
            .collect()
    } else {
        vec![]
    };
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut out: String = text
        .lines()
        .enumerate()
        .filter(|(i, _)| !old.contains(&(i + 1)))
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    let mut key = key.clone();
    key.set_comment("");
    out += &format!("{} {}\n", host_entry(host, port), key.to_openssh()?);
    crate::write_file(path, out.as_bytes())
}
fn hex_md5(key: &PublicKey) -> String {
    use md5::Digest;
    let hash = md5::Md5::digest(key.to_bytes().unwrap_or_default());
    let pairs: Vec<_> = hash.iter().map(|b| format!("{b:02x}")).collect();
    pairs.join(":")
}
/// Whether a manually configured entry (fingerprint or key) names this host key.
fn accepts(entry: &str, key: &PublicKey) -> bool {
    use base64::Engine;
    let entry = entry.trim();
    let entry = entry.rsplit(' ').next().unwrap_or(entry);
    let sha = key.fingerprint(HashAlg::Sha256).to_string();
    if entry.trim_end_matches('=') == sha || entry == sha.trim_start_matches("SHA256:") {
        return true;
    }
    let hex = entry.strip_prefix("MD5:").unwrap_or(entry);
    hex.eq_ignore_ascii_case(&hex_md5(key))
        || base64::engine::general_purpose::STANDARD
            .decode(entry)
            .is_ok_and(|blob| key.to_bytes().is_ok_and(|k| k == blob))
}
/// Checks the text typed in the list of accepted host keys.
pub fn valid_accept_entry(entry: &str) -> bool {
    use base64::Engine;
    let last = entry.trim().rsplit(' ').next().unwrap_or_default();
    let hex = last.strip_prefix("MD5:").unwrap_or(last);
    last.strip_prefix("SHA256:").is_some_and(|s| s.len() >= 43)
        || hex.split(':').count() == 16 && hex.split(':').all(|b| u8::from_str_radix(b, 16).is_ok())
        || base64::engine::general_purpose::STANDARD
            .decode(last)
            .is_ok_and(|b| b.len() > 30)
}

pub(crate) enum Target {
    /// Connects to a host reachable from this computer.
    Address(String, u16),
    /// Lets the remote program choose the destination through SOCKS.
    Socks,
    /// Belongs to a program that shares this connection.
    Shared(russh::server::Handle, String, u32),
}
/// State shared by the connection, its forwarded ports and the terminal.
pub(crate) struct Shared {
    pub front: Arc<dyn Front>,
    profile: Profile,
    pub remote: Mutex<HashMap<u32, Target>>,
    /// Open port forwardings, by their text in the settings.
    tunnels: Mutex<HashMap<String, Vec<AbortHandle>>>,
    x11: Mutex<Option<Arc<X11>>>,
    pub agent: AtomicBool,
    open: AtomicUsize,
    changed: Notify,
    failure: Mutex<Option<String>>,
}
impl Shared {
    /// Runs one forwarded connection and counts it while it is open.
    pub fn spawn(self: &Arc<Self>, work: impl Future<Output = Result<()>> + Send + 'static) {
        let this = self.clone();
        this.open.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            if let Err(e) = work.await {
                this.front.event(&format!("Forwarded connection: {e:#}"));
            }
            this.open.fetch_sub(1, Ordering::SeqCst);
            this.changed.notify_waiters();
        });
    }
    async fn idle(&self) {
        loop {
            let changed = self.changed.notified();
            if self.open.load(Ordering::SeqCst) == 0 {
                return;
            }
            changed.await;
        }
    }
}
struct X11 {
    host: String,
    port: u16,
    screen: u32,
    fake: Vec<u8>,
    real: Option<(Vec<u8>, Vec<u8>)>,
}
/// Finds the MIT cookie for a display in an X authority file.
fn read_authority(data: &[u8], display: u16) -> Option<(Vec<u8>, Vec<u8>)> {
    fn field<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
        let n = u16::from_be_bytes(data.get(..2)?.try_into().ok()?) as usize;
        let value = data.get(2..2 + n)?;
        *data = &data[2 + n..];
        Some(value)
    }
    let mut rest = data;
    while rest.len() > 2 {
        rest = &rest[2..];
        let _address = field(&mut rest)?;
        let number = field(&mut rest)?;
        let name = field(&mut rest)?;
        let cookie = field(&mut rest)?;
        if name == b"MIT-MAGIC-COOKIE-1"
            && (number.is_empty() || number == display.to_string().as_bytes())
        {
            return Some((name.to_vec(), cookie.to_vec()));
        }
    }
    None
}
impl X11 {
    fn new(o: &Options) -> Result<Self> {
        let env = std::env::var("DISPLAY").unwrap_or_default();
        let display = match o.x11_display.trim() {
            "" if env.is_empty() => "localhost:0",
            "" => env.as_str(),
            other => other,
        };
        let (host, rest) = display
            .rsplit_once(':')
            .context("Invalid X display location")?;
        let (number, screen) = rest.split_once('.').unwrap_or((rest, "0"));
        let number: u16 = number.parse().context("Invalid X display number")?;
        let host = match host.trim_end_matches("/unix").trim_matches(['[', ']']) {
            "" | "unix" => "localhost",
            other => other,
        };
        let file = match o.x11_authority.trim() {
            "" => std::env::var_os("XAUTHORITY").map(PathBuf::from),
            path => Some(path.into()),
        };
        Ok(Self {
            host: host.into(),
            port: 6000 + number,
            screen: screen.parse().unwrap_or(0),
            fake: rand::random::<[u8; 16]>().to_vec(),
            real: file
                .and_then(|f| std::fs::read(f).ok())
                .and_then(|d| read_authority(&d, number)),
        })
    }
    /// Checks the cookie of a new X client and replaces it with the real one.
    fn translate(&self, hello: &[u8]) -> Result<Vec<u8>> {
        let big = match hello.first() {
            Some(b'B') => true,
            Some(b'l') => false,
            _ => bail!("Not an X11 connection"),
        };
        let number = |at: usize| {
            let pair = [hello[at], hello[at + 1]];
            if big {
                u16::from_be_bytes(pair) as usize
            } else {
                u16::from_le_bytes(pair) as usize
            }
        };
        let name_len = number(6);
        let data_at = 12 + name_len.next_multiple_of(4);
        let cookie = hello.get(data_at..data_at + number(8)).unwrap_or(&[]);
        ensure!(
            &hello[12..12 + name_len] == b"MIT-MAGIC-COOKIE-1" && cookie == self.fake,
            "An X11 client presented the wrong authorisation"
        );
        let empty = (vec![], vec![]);
        let (name, data) = self.real.as_ref().unwrap_or(&empty);
        let mut out = hello[..6].to_vec();
        for n in [name.len(), data.len()] {
            let n = n as u16;
            out.extend(if big {
                n.to_be_bytes()
            } else {
                n.to_le_bytes()
            });
        }
        out.extend([0, 0]);
        for part in [name, data] {
            out.extend(part);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        Ok(out)
    }
}
/// Reads the first message of an X client.
async fn x11_hello(s: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut hello = vec![0; 12];
    s.read_exact(&mut hello).await?;
    let read = |at: usize| {
        let pair = [hello[at], hello[at + 1]];
        if hello[0] == b'B' {
            u16::from_be_bytes(pair) as usize
        } else {
            u16::from_le_bytes(pair) as usize
        }
    };
    let rest = read(6).next_multiple_of(4) + read(8).next_multiple_of(4);
    let start = hello.len();
    hello.resize(start + rest, 0);
    s.read_exact(&mut hello[start..]).await?;
    Ok(hello)
}

pub struct Client {
    host: String,
    port: u16,
    path: PathBuf,
    /// Set when the operating system already vouches for the other end.
    local: bool,
    authorities: Vec<Authority>,
    checked: bool,
    pub(crate) shared: Arc<Shared>,
}
impl Client {
    fn event(&self, text: &str) {
        self.shared.front.event(text)
    }
    fn certificate(&self, cert: &ssh_key::Certificate) -> Result<()> {
        let mut matched = vec![];
        for ca in &self.authorities {
            if let Ok(key) = PublicKey::from_openssh(&ca.key)
                && key.key_data() == cert.signature_key()
                && host_matches(&ca.hosts, &self.host, self.port).unwrap_or(false)
            {
                matched.push(key.fingerprint(HashAlg::Sha256));
            }
        }
        ensure!(
            !matched.is_empty(),
            "The host certificate for {} is signed by an authority that is not trusted for it ({})",
            self.host,
            cert.signature_key().fingerprint(HashAlg::Sha256)
        );
        ensure!(cert.cert_type().is_host(), "Not a host certificate");
        cert.validate(&matched)
            .context("The host certificate is not valid")?;
        ensure!(
            cert.valid_principals().is_empty()
                || cert
                    .valid_principals()
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&self.host)),
            "The host certificate does not name {}",
            self.host
        );
        Ok(())
    }
}
impl client::Handler for Client {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, server: &PublicKeyOrCertificate) -> Result<bool> {
        if self.local {
            return Ok(true);
        }
        let key = match server {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate(cert) => {
                self.certificate(cert)?;
                self.event(&format!(
                    "Host certificate accepted: id \"{}\"",
                    cert.key_id()
                ));
                return Ok(true);
            }
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        let id = format!("{} port {}", self.host, self.port);
        self.event(&format!(
            "Host key fingerprint is: {} {fingerprint}",
            key.algorithm()
        ));
        let accepted = &self.shared.profile.options.accept_keys;
        if !accepted.is_empty() {
            ensure!(
                accepted.iter().any(|e| accepts(e, key)),
                "The host key does not match the ones configured for this session: {fingerprint}"
            );
            return Ok(true);
        }
        let known = keys::known_hosts::known_host_keys_path(&self.host, self.port, &self.path)?;
        if known.iter().any(|(_, k)| k.key_data() == key.key_data()) {
            return Ok(true);
        }
        let changed = known
            .iter()
            .any(|(_, k)| same_algorithm(&k.algorithm(), &key.algorithm()));
        let question = if changed {
            format!(
                "WARNING - POTENTIAL SECURITY BREACH!\n\n\
                 The host key for {id} does not match the saved one. Either the administrator \
                 changed it, or you are connected to another computer that pretends to be the \
                 server.\n\nNew {} key fingerprint:\n{fingerprint}\n\n\
                 If you were expecting this change and trust the new key, replace the saved key \
                 and continue. If you are not completely sure it is safe, abandon the connection.",
                key.algorithm()
            )
        } else {
            let other = if known.is_empty() {
                ""
            } else {
                "\n\nA key of another type is already saved for this server."
            };
            format!(
                "The host key is not saved for this server:\n{id}\n\nIts {} key fingerprint is:\n\
                 {fingerprint}{other}\n\nCompare it with the one your administrator gave you.",
                key.algorithm()
            )
        };
        let front = self.shared.front.clone();
        let trust = tokio::task::spawn_blocking(move || front.host_key(&question, changed)).await?;
        match trust {
            Trust::Save => remember(&self.path, &self.host, self.port, key)?,
            Trust::Once => {}
            Trust::Reject => bail!("Host key rejected"),
        }
        Ok(true)
    }
    async fn kex_done(
        &mut self,
        _: Option<&[u8]>,
        names: &russh::Names,
        _: &mut client::Session,
    ) -> Result<()> {
        self.event(&format!(
            "Key exchange {} with {} host key; ciphers {} (out), {} (in); MAC {} (out), {} (in)",
            names.kex.as_ref(),
            names.key,
            names.client_cipher.as_ref(),
            names.server_cipher.as_ref(),
            names.client_mac.as_ref(),
            names.server_mac.as_ref()
        ));
        if self.local || std::mem::replace(&mut self.checked, true) {
            return Ok(());
        }
        let o = &self.shared.profile.options;
        let mut weak = vec![];
        if below_warning(&o.kex, KEX, |id| kex_group(id).contains(&names.kex)) {
            weak.push(format!("key exchange algorithm {}", names.kex.as_ref()));
        }
        if below_warning(&o.host_key_order, HOST_KEYS, |id| {
            host_key_group(id).contains(&names.key)
        }) {
            weak.push(format!("host key algorithm {}", names.key));
        }
        for name in [&names.client_cipher, &names.server_cipher] {
            let text = format!("cipher {}", name.as_ref());
            if below_warning(&o.ciphers, CIPHERS, |id| cipher_group(id).contains(name))
                && !weak.contains(&text)
            {
                weak.push(text);
            }
        }
        for item in weak {
            let front = self.shared.front.clone();
            let question = format!(
                "The first {item} supported by the server is below the configured warning \
                 threshold. Continue with the connection?"
            );
            ensure!(
                tokio::task::spawn_blocking(move || front.confirm(&question)).await?,
                "Connection abandoned because of a weak algorithm"
            );
        }
        Ok(())
    }
    async fn auth_banner(&mut self, banner: &str, _: &mut client::Session) -> Result<()> {
        if self.shared.profile.options.banner && !self.local {
            let clean: String = banner
                .replace("\r\n", "\n")
                .chars()
                .filter(|c| !c.is_control() || "\n\t".contains(*c))
                .collect();
            let mut text = String::from("-- Pre-authentication banner message from server: --\r\n");
            for line in clean.trim_end().split('\n') {
                text += &format!("| {line}\r\n");
            }
            text += "-- End of banner message from server ------------------\r\n";
            self.shared.front.show(&text);
        }
        Ok(())
    }
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<Msg>,
        address: &str,
        port: u32,
        originator: &str,
        originator_port: u32,
        reply: ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<()> {
        let target = match self.shared.remote.lock().unwrap().get(&port) {
            Some(Target::Address(h, p)) => Target::Address(h.clone(), *p),
            Some(Target::Socks) => Target::Socks,
            Some(Target::Shared(h, a, p)) => Target::Shared(h.clone(), a.clone(), *p),
            None => {
                self.event(&format!(
                    "Refused unexpected forwarding from {address}:{port}"
                ));
                return Ok(());
            }
        };
        reply.accept().await;
        let (from, shared) = (originator.to_string(), self.shared.clone());
        self.shared.spawn(async move {
            let mut s = channel.into_stream();
            match target {
                Target::Address(host, port) => {
                    shared.front.event(&format!(
                        "Forwarded connection from {from}:{originator_port} to {host}:{port}"
                    ));
                    let mut to = TcpStream::connect((host.as_str(), port)).await?;
                    copy_bidirectional(&mut s, &mut to).await?;
                }
                Target::Socks => {
                    let (host, port) = socks_request(&mut s).await?;
                    let mut to = TcpStream::connect((host.as_str(), port)).await?;
                    copy_bidirectional(&mut s, &mut to).await?;
                }
                Target::Shared(handle, address, port) => {
                    let to = handle
                        .channel_open_forwarded_tcpip(address, port, from, originator_port)
                        .await?;
                    copy_bidirectional(&mut s, &mut to.into_stream()).await?;
                }
            }
            Ok(())
        });
        Ok(())
    }
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<()> {
        if !self.shared.agent.load(Ordering::SeqCst) {
            self.event("Refused an agent connection that was not requested");
            return Ok(());
        }
        reply.accept().await;
        self.shared.spawn(async move {
            let mut agent = open_agent().await?.into_inner();
            let mut server = channel.into_stream();
            // One request at a time: a pipe cannot say that no more requests will come
            while let Ok(request) = agent_message(&mut server).await {
                agent.write_all(&request).await?;
                agent.flush().await?;
                server.write_all(&agent_message(&mut agent).await?).await?;
                server.flush().await?;
            }
            Ok(())
        });
        Ok(())
    }
    async fn server_channel_open_x11(
        &mut self,
        channel: russh::Channel<Msg>,
        originator: &str,
        originator_port: u32,
        reply: ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<()> {
        let Some(x11) = self.shared.x11.lock().unwrap().clone() else {
            self.event("Refused an X11 connection that was not requested");
            return Ok(());
        };
        self.event(&format!(
            "Received X11 connection from {originator}:{originator_port}"
        ));
        reply.accept().await;
        self.shared.spawn(async move {
            let mut s = channel.into_stream();
            let hello = x11.translate(&x11_hello(&mut s).await?)?;
            let mut to = TcpStream::connect((x11.host.as_str(), x11.port))
                .await
                .context("Could not reach the X server")?;
            to.write_all(&hello).await?;
            copy_bidirectional(&mut s, &mut to).await?;
            Ok(())
        });
        Ok(())
    }
    async fn disconnected(&mut self, reason: DisconnectReason<anyhow::Error>) -> Result<()> {
        let text = match &reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                let normal = matches!(info.reason_code, russh::Disconnect::ByApplication);
                let text = format!("Remote side closed the connection: {}", info.message);
                if normal {
                    self.event(&text);
                    return Ok(());
                }
                text
            }
            DisconnectReason::Error(e) => format!("{e:#}"),
        };
        self.event(&text);
        *self.shared.failure.lock().unwrap() = Some(text);
        match reason {
            DisconnectReason::Error(e) => Err(e),
            _ => Ok(()),
        }
    }
}

pub const PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
pub type Agent =
    AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin + 'static>>;
/// Reads one message of the agent protocol, with its length in front.
async fn agent_message(from: &mut (impl AsyncRead + Unpin)) -> Result<Zeroizing<Vec<u8>>> {
    let n = from.read_u32().await?;
    ensure!(n <= 262144, "The agent message is too long");
    let mut message = Zeroizing::new(vec![0; n as usize + 4]);
    message[..4].copy_from_slice(&n.to_be_bytes());
    from.read_exact(&mut message[4..]).await?;
    Ok(message)
}
/// Connects to Pageant if it runs, and otherwise to the Windows OpenSSH agent.
pub async fn open_agent() -> Result<Agent> {
    if crate::agent::running()
        && let Ok(agent) = AgentClient::connect_pageant().await
    {
        return Ok(agent.dynamic());
    }
    Ok(AgentClient::connect_named_pipe(PIPE)
        .await
        .context("Neither Pageant nor the Windows OpenSSH agent is running")?
        .dynamic())
}

/// An open and authenticated SSH connection.
#[derive(Clone)]
pub struct Connection {
    pub handle: Arc<client::Handle<Client>>,
    pub(crate) shared: Arc<Shared>,
}
impl Connection {
    /// Cookie and screen for an X11 request, with the settings of this window.
    pub(crate) fn x11(&self) -> Result<(String, u32)> {
        let mut slot = self.shared.x11.lock().unwrap();
        let x11 = match &*slot {
            Some(x) => x.clone(),
            None => slot
                .insert(Arc::new(X11::new(&self.shared.profile.options)?))
                .clone(),
        };
        Ok((
            x11.fake.iter().map(|b| format!("{b:02x}")).collect(),
            x11.screen,
        ))
    }
    /// Explains why the connection ended, if it was not a normal end.
    fn failure(&self) -> Option<String> {
        self.shared.failure.lock().unwrap().clone()
    }
}

/// Waits for the first bytes of the server before anything is sent.
async fn wait_greeting(mut s: Stream) -> Result<Stream> {
    let mut first = vec![0; 256];
    let n = s.read(&mut first).await?;
    ensure!(n > 0, "The server closed the connection");
    first.truncate(n);
    let (read, write) = tokio::io::split(s);
    let read = std::io::Cursor::new(first).chain(read);
    Ok(Box::new(tokio::io::join(read, write)))
}
/// Copies the traffic to the raw data log.
struct Tap {
    inner: Stream,
    front: Arc<dyn Front>,
}
impl tokio::io::AsyncRead for Tap {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let done = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        if done.is_ready() && buf.filled().len() > before {
            self.front.raw(true, &buf.filled()[before..]);
        }
        done
    }
}
impl tokio::io::AsyncWrite for Tap {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let done = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &done {
            self.front.raw(false, &buf[..*n]);
        }
        done
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Connects, checks the host key and logs in.
pub async fn connect(p: &Profile, front: &Arc<dyn Front>) -> Result<Connection> {
    p.validate()?;
    let o = &p.options;
    let (host, port) = p.logical();
    let path = config_dir()?.join("known_hosts");
    let known = if path.try_exists()? {
        keys::known_hosts::known_host_keys_path(&host, port, &path)?
            .into_iter()
            .map(|(_, k)| k)
            .collect()
    } else {
        // russh expects the file to exist when it looks up a key
        std::fs::File::create(&path)?;
        vec![]
    };
    let authorities = load_authorities().unwrap_or_default();
    let shared = Arc::new(Shared {
        front: front.clone(),
        profile: p.clone(),
        remote: Mutex::default(),
        tunnels: Mutex::default(),
        x11: Mutex::default(),
        agent: AtomicBool::new(false),
        open: AtomicUsize::new(0),
        changed: Notify::new(),
        failure: Mutex::default(),
    });
    let mut handler = Client {
        host: host.clone(),
        port,
        path,
        local: false,
        checked: false,
        shared: shared.clone(),
        authorities: vec![],
    };
    if o.share && o.share_downstream && !p.user.is_empty() {
        match share::join(p).await {
            Ok(Some(stream)) => {
                front.event("Using an existing shared connection");
                handler.local = true;
                let config = Arc::new(client::Config::default());
                let mut handle = client::connect_stream(config, stream, handler).await?;
                ensure!(
                    handle.authenticate_none(p.user.as_str()).await?.success(),
                    "The shared connection was refused"
                );
                front.show("Using an existing shared connection.\r\n");
                let handle = Arc::new(handle);
                return Ok(Connection { handle, shared });
            }
            Ok(None) => {}
            Err(e) => front.event(&format!("Could not use the shared connection: {e:#}")),
        }
        handler = Client {
            local: false,
            ..handler
        };
    }
    let config = client::Config {
        client_id: russh::SshId::Standard(Cow::Owned(format!(
            "SSH-2.0-rs-putty_{}",
            crate::VERSION
        ))),
        keepalive_interval: (o.keepalive > 0).then(|| Duration::from_secs(o.keepalive.min(86400))),
        limits: limits(o)?,
        preferred: preferred(o, &known, !authorities.is_empty()),
        // Allow the old 2048-bit groups that some servers still choose
        gex: client::GexParams::new(2048, 4096, 8192)?,
        ..Default::default()
    };
    handler.authorities = authorities;
    let mut stream = net::open(p, &p.host, p.port as u16, front).await?;
    if front.wants_raw() {
        stream = Box::new(Tap {
            inner: stream,
            front: front.clone(),
        });
    }
    if o.wait_greeting == 1 {
        stream = wait_greeting(stream).await?;
    }
    // The limit covers the key exchange. A question about the host key can take longer
    let mut handle = timeout(
        Duration::from_secs(600),
        client::connect_stream(Arc::new(config), stream, handler),
    )
    .await
    .context("Connection timed out")??;
    let user = login(&mut handle, p, front).await?;
    let handle = Arc::new(handle);
    let connection = Connection { handle, shared };
    if o.share && o.share_upstream {
        let mut p = p.clone();
        p.user = user;
        if let Err(e) = share::serve(&p, connection.clone()) {
            front.event(&format!("This connection will not be shared: {e:#}"));
        }
    }
    Ok(connection)
}

/// What is left after an attempt to log in.
enum Step {
    Done,
    Again(MethodSet, bool),
}
impl From<AuthResult> for Step {
    fn from(r: AuthResult) -> Self {
        match r {
            AuthResult::Success => Step::Done,
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => Step::Again(remaining_methods, partial_success),
        }
    }
}
async fn agent_login(
    s: &mut client::Handle<Client>,
    user: &str,
    only: Option<&PublicKey>,
    front: &Arc<dyn Front>,
) -> Result<Option<Step>> {
    let mut agent = match open_agent().await {
        Ok(agent) => agent,
        Err(e) => {
            front.event(&format!("{e:#}"));
            return Ok(None);
        }
    };
    let hash = s.best_supported_rsa_hash().await?.flatten();
    let identities = match agent.request_identities().await {
        Ok(identities) => identities,
        Err(e) => {
            front.event(&format!("The SSH agent did not answer: {e}"));
            return Ok(None);
        }
    };
    front.event(&format!("The agent has {} SSH keys", identities.len()));
    let mut last = None;
    for id in identities {
        let key = id.public_key().into_owned();
        if only.is_some_and(|k| k.key_data() != key.key_data()) {
            continue;
        }
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        front.event(&format!("Trying agent key {fingerprint}"));
        let rsa = key.algorithm().is_rsa().then_some(hash).flatten();
        let result = match id {
            AgentIdentity::Certificate { certificate, .. } => {
                s.authenticate_certificate_with(user, certificate, rsa, &mut agent)
                    .await
            }
            AgentIdentity::PublicKey { key, .. } => {
                s.authenticate_publickey_with(user, key, rsa, &mut agent)
                    .await
            }
        };
        let step = match result {
            Ok(result) => Step::from(result),
            Err(e) => {
                front.event(&format!("The agent could not use {fingerprint}: {e}"));
                continue;
            }
        };
        match step {
            Step::Again(methods, false) if methods.contains(&MethodKind::PublicKey) => {
                last = Some(Step::Again(methods, false));
            }
            other => {
                front.event(&format!("The server accepted agent key {fingerprint}"));
                return Ok(Some(other));
            }
        }
    }
    Ok(last)
}
/// Opens the key file, asking for its passphrase when it has one.
async fn open_key(path: &str, front: &Arc<dyn Front>) -> Result<keygen::UserKey> {
    let info = keygen::inspect(path)?;
    ensure!(info.private, "it only holds a public key");
    if !info.encrypted {
        return keygen::open(path, "");
    }
    let name = if info.comment.is_empty() {
        path
    } else {
        &info.comment
    };
    for _ in 0..3 {
        let secret = front
            .prompt(&format!("Passphrase for key \"{name}\": "), false)
            .await?;
        ensure!(!secret.is_empty(), "No passphrase given");
        match keygen::open(path, &secret) {
            Ok(key) => return Ok(key),
            Err(_) => front.show("Wrong passphrase\r\n"),
        }
    }
    bail!("Wrong passphrase")
}
async fn key_login(
    s: &mut client::Handle<Client>,
    user: &str,
    p: &Profile,
    front: &Arc<dyn Front>,
) -> Result<Option<Step>> {
    front.event(&format!("Reading key file \"{}\"", p.key));
    let keygen::UserKey { key, certificate } = match open_key(&p.key, front).await {
        Ok(key) => key,
        Err(e) => {
            front.show(&format!("Unable to use key file \"{}\" ({e:#})\r\n", p.key));
            return Ok(None);
        }
    };
    let hash = s.best_supported_rsa_hash().await?.flatten();
    let hash = key.algorithm().is_rsa().then_some(hash).flatten();
    let cert = p.options.certificate.trim();
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    let certificate = if cert.is_empty() {
        certificate
    } else {
        Some(
            keys::load_openssh_certificate(cert)
                .with_context(|| format!("Could not read the certificate {cert}"))?,
        )
    };
    let result = match certificate {
        None => s.authenticate_publickey(user, key).await?,
        Some(cert) => s.authenticate_openssh_cert(user, key, cert).await?,
    };
    if let AuthResult::Failure {
        partial_success: false,
        ..
    } = &result
    {
        front.show("Server refused our key\r\n");
    }
    Ok(Some(result.into()))
}
/// Runs keyboard-interactive login. The flag tells whether the server asked anything.
async fn interactive_login(
    s: &mut client::Handle<Client>,
    user: &str,
    password: &mut Option<Zeroizing<String>>,
    plugin: &mut Option<Plugin>,
    front: &Arc<dyn Front>,
) -> Result<(Step, bool)> {
    let mut asked = false;
    let mut helper = match plugin {
        Some(p) => {
            if p.accept(front).await? {
                Some(p)
            } else {
                None
            }
        }
        None => None,
    };
    let mut reply = s
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await?;
    loop {
        match reply {
            KeyboardInteractiveAuthResponse::Success => {
                if let Some(p) = helper {
                    p.finish(true).await?;
                }
                return Ok((Step::Done, asked));
            }
            KeyboardInteractiveAuthResponse::Failure {
                remaining_methods,
                partial_success,
            } => {
                if let Some(p) = helper {
                    p.finish(partial_success).await?;
                }
                return Ok((Step::Again(remaining_methods, partial_success), asked));
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let prompts: Vec<_> = prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                asked |= !prompts.is_empty();
                let answers = if let Some(p) = &mut helper {
                    p.answer(&name, &instructions, &prompts, front).await?
                } else {
                    ask_all(&name, &instructions, &prompts, password, front).await?
                };
                reply = s.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
}
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect::<String>()
        .replace('\n', "\r\n")
}
pub(crate) async fn ask_all(
    name: &str,
    instructions: &str,
    prompts: &[(String, bool)],
    password: &mut Option<Zeroizing<String>>,
    front: &Arc<dyn Front>,
) -> Result<Vec<String>> {
    for text in [name, instructions] {
        if !text.trim().is_empty() {
            front.show(&format!("{}\r\n", printable(text.trim_end())));
        }
    }
    let mut out = vec![];
    for (prompt, echo) in prompts {
        // A password from the command line answers the first hidden question
        let answer = match password.take_if(|_| !echo) {
            Some(p) => p,
            None => front.prompt(&printable(prompt), *echo).await?,
        };
        out.push(answer.to_string());
    }
    Ok(out)
}

/// Tries every configured login method that the server allows.
async fn login(
    s: &mut client::Handle<Client>,
    p: &Profile,
    front: &Arc<dyn Front>,
) -> Result<String> {
    let o = &p.options;
    let mut password = (!p.password.is_empty()).then(|| p.password.clone());
    let mut user = p.user.trim().to_string();
    let mut plugin = None;
    if !o.plugin.trim().is_empty() {
        let (host, port) = p.logical();
        let (helper, name) = Plugin::start(&o.plugin, &host, port, &user).await?;
        plugin = Some(helper);
        if !name.is_empty() {
            user = name;
        }
    }
    if user.is_empty() && o.system_user {
        user = std::env::var("USERNAME").unwrap_or_default();
    }
    let ask_user = user.is_empty();
    'user: loop {
        if user.is_empty() {
            user = front.prompt("login as: ", true).await?.trim().to_string();
            if user.is_empty() {
                continue;
            }
        }
        front.event(&format!("Logging in as \"{user}\""));
        let mut step = Step::from(s.authenticate_none(user.as_str()).await?);
        // Whether the server has checked anything about the user
        let mut proof = false;
        let (mut gss, mut agent, mut key, mut keyboard) = (
            o.gssapi && !o.no_auth,
            p.agent,
            !p.key.is_empty(),
            o.interactive,
        );
        loop {
            let methods = match step {
                Step::Done => {
                    ensure!(
                        proof || !o.no_trivial,
                        "The server accepted the login without asking for anything, and this \
                         session is configured to refuse that."
                    );
                    front.event("Access granted");
                    return Ok(user);
                }
                Step::Again(methods, partial) => {
                    ensure!(!o.no_auth, "The server requires authentication");
                    if partial {
                        front.show("Further authentication required\r\n");
                    }
                    methods
                }
            };
            let has = |m| methods.contains(&m);
            if has(MethodKind::GssapiWithMic) && std::mem::take(&mut gss) {
                match gssapi::login(s, &user, p, front).await {
                    Ok(result) => {
                        step = result.into();
                        proof = true;
                    }
                    Err(e) => {
                        front.event(&format!("GSSAPI authentication not possible: {e:#}"));
                        step = Step::Again(methods, false);
                    }
                }
            } else if has(MethodKind::PublicKey) && std::mem::take(&mut agent) {
                // The configured key file selects one key of the agent
                let info = (!p.key.is_empty())
                    .then(|| keygen::inspect(&p.key).ok())
                    .flatten();
                key &= info.as_ref().is_none_or(|i| i.private);
                let only = info.and_then(|i| i.public);
                let result = agent_login(s, &user, only.as_ref(), front).await?;
                proof |= result.is_some();
                step = result.unwrap_or(Step::Again(methods, false));
            } else if has(MethodKind::PublicKey) && std::mem::take(&mut key) {
                proof = true;
                let result = key_login(s, &user, p, front).await?;
                step = result.unwrap_or(Step::Again(methods, false));
            } else if has(MethodKind::KeyboardInteractive) && keyboard {
                let (result, asked) =
                    interactive_login(s, &user, &mut password, &mut plugin, front).await?;
                proof |= asked;
                if let Step::Again(_, partial) = &result {
                    keyboard = asked;
                    if asked && !partial {
                        front.show("Access denied\r\n");
                    }
                    if o.change_user && ask_user && asked {
                        user.clear();
                        continue 'user;
                    }
                }
                step = result;
            } else if has(MethodKind::Password) {
                let secret = match password.take() {
                    Some(secret) => secret,
                    None => {
                        let label = format!("{user}@{}'s password: ", p.host);
                        front.prompt(&label, false).await?
                    }
                };
                proof = true;
                step = s
                    .authenticate_password(user.as_str(), secret.as_str())
                    .await?
                    .into();
                if let Step::Again(_, partial) = &step {
                    if !partial {
                        front.show("Access denied\r\n");
                    }
                    if o.change_user && ask_user {
                        user.clear();
                        continue 'user;
                    }
                }
            } else {
                let sent: Vec<&str> = methods.iter().map(<&str>::from).collect();
                bail!(
                    "No supported authentication methods available (server sent: {})",
                    sent.join(",")
                );
            }
        }
    }
}

/// Connects through another SSH server.
pub async fn proxy(
    p: &Profile,
    host: &str,
    port: u16,
    line: String,
    front: &Arc<dyn Front>,
) -> Result<Stream> {
    let o = &p.options;
    let sessions = load_sessions()?;
    // The proxy name can be a saved session with its own key and options
    let mut jump = match sessions.get(&o.proxy_host) {
        Some(saved) if saved.protocol == Protocol::Ssh && !saved.host.is_empty() => saved.clone(),
        _ => {
            let mut jump = sessions[DEFAULT_SESSION].clone();
            jump.host = o.proxy_host.clone();
            jump.port = o.proxy_port.into();
            jump
        }
    };
    jump.protocol = Protocol::Ssh;
    jump.options.logical_host.clear();
    if !o.proxy_user.is_empty() {
        jump.user = o.proxy_user.clone();
    }
    jump.password = Zeroizing::new(o.proxy_password.clone());
    let c = connect(&jump, front).await?;
    let channel = match o.proxy {
        4 => {
            c.handle
                .channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0)
                .await?
        }
        kind => {
            let ch = c.handle.channel_open_session().await?;
            if kind == 5 {
                ch.exec(true, line).await?;
            } else {
                ch.request_subsystem(true, line).await?;
            }
            ch
        }
    };
    /// Keeps the outer connection open while the inner one uses it.
    struct Kept<S>(S, #[allow(dead_code)] Connection);
    impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Kept<S> {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }
    impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Kept<S> {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }
    Ok(Box::new(Kept(channel.into_stream(), c)))
}

/// One forwarded port, as stored in a session: `L8080=host:80`, `4R2222=host:22`
/// or `D1080`, with an optional listening address before the port.
#[derive(Clone, Debug, PartialEq)]
pub struct Tunnel {
    pub family: u8,
    pub kind: char,
    pub address: String,
    pub port: u16,
    pub host: String,
    pub host_port: u16,
}
pub fn split_port(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.rsplit_once(':')?;
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    Some((host.into(), port.trim().parse().ok()?))
}
impl Tunnel {
    pub fn parse(text: &str) -> Result<Self> {
        let (family, rest) = match text.as_bytes().first() {
            Some(b'4') => (1, &text[1..]),
            Some(b'6') => (2, &text[1..]),
            _ => (0, text),
        };
        let kind = rest.chars().next().unwrap_or(' ').to_ascii_uppercase();
        ensure!("LRD".contains(kind), "Invalid forwarded port: {text}");
        let (source, target) = rest[1..].split_once('=').unwrap_or((&rest[1..], ""));
        let (address, port) = match split_port(source) {
            Some(pair) => pair,
            None => (
                String::new(),
                source
                    .trim()
                    .parse()
                    .context("Specify a source port number")?,
            ),
        };
        let (host, host_port) = match split_port(target) {
            Some(pair) if !pair.0.is_empty() => pair,
            _ if target.is_empty() && kind != 'L' => (String::new(), 0),
            _ => bail!("Specify a destination address in the form \"host.name:port\""),
        };
        ensure!(port != 0 || kind == 'R', "Specify a source port number");
        Ok(Self {
            family,
            kind,
            address,
            port,
            host,
            host_port,
        })
    }
}

async fn read_text(s: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<String> {
    let mut out = vec![];
    loop {
        match s.read_u8().await? {
            0 => return Ok(String::from_utf8(out)?),
            b => out.push(b),
        }
        ensure!(out.len() < 512, "SOCKS request too long");
    }
}
/// Reads a SOCKS 4, 4a or 5 request and accepts it.
async fn socks_request<S>(s: &mut S) -> Result<(String, u16)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let refused = "Unsupported SOCKS request";
    match s.read_u8().await? {
        4 => {
            ensure!(s.read_u8().await? == 1, refused);
            let port = s.read_u16().await?;
            let mut ip = [0; 4];
            s.read_exact(&mut ip).await?;
            read_text(s).await?;
            let host = if ip[..3] == [0, 0, 0] && ip[3] != 0 {
                read_text(s).await?
            } else {
                std::net::Ipv4Addr::from(ip).to_string()
            };
            s.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await?;
            Ok((host, port))
        }
        5 => {
            let mut methods = vec![0; s.read_u8().await? as usize];
            s.read_exact(&mut methods).await?;
            if !methods.contains(&0) {
                s.write_all(&[5, 255]).await?;
                bail!("The SOCKS client requires authentication");
            }
            s.write_all(&[5, 0]).await?;
            let mut head = [0; 4];
            s.read_exact(&mut head).await?;
            if head[1] != 1 {
                s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                bail!(refused);
            }
            let host = match head[3] {
                1 => {
                    let mut ip = [0; 4];
                    s.read_exact(&mut ip).await?;
                    std::net::Ipv4Addr::from(ip).to_string()
                }
                4 => {
                    let mut ip = [0; 16];
                    s.read_exact(&mut ip).await?;
                    std::net::Ipv6Addr::from(ip).to_string()
                }
                3 => {
                    let mut name = vec![0; s.read_u8().await? as usize];
                    s.read_exact(&mut name).await?;
                    String::from_utf8(name)?
                }
                _ => bail!(refused),
            };
            let port = s.read_u16().await?;
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            Ok((host, port))
        }
        _ => bail!(refused),
    }
}

/// Listens on a local port and carries each connection through the server.
/// The address that the server listens on.
fn remote_address(t: &Tunnel, any: bool) -> &str {
    match (t.address.as_str(), any) {
        ("", true) | ("*", _) => "",
        ("", false) => "localhost",
        (other, _) => other,
    }
}
async fn listen(c: &Connection, t: Tunnel, any: bool) -> Result<Vec<AbortHandle>> {
    let address = match (t.address.as_str(), any) {
        ("", true) | ("*", _) => {
            if t.family == 2 {
                "::"
            } else {
                "0.0.0.0"
            }
        }
        ("", false) if t.family == 2 => "::1",
        ("" | "localhost", _) => "127.0.0.1",
        (other, _) => other,
    };
    let mut listeners = vec![TcpListener::bind((address, t.port)).await?];
    if t.family == 0 && address == "127.0.0.1" {
        // The same port on IPv6, when it is available
        listeners.extend(TcpListener::bind(("::1", t.port)).await.ok());
    }
    let mut tasks = vec![];
    for listener in listeners {
        let (c, t) = (c.clone(), t.clone());
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, from) = tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok(pair) => pair,
                        Err(_) => break,
                    },
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {
                        // Free the port soon after the connection ends
                        if c.handle.is_closed() {
                            break;
                        }
                        continue;
                    }
                };
                let (link, t) = (c.clone(), t.clone());
                c.shared.spawn(async move {
                    let (host, port) = if t.kind == 'D' {
                        socks_request(&mut socket).await?
                    } else {
                        (t.host, t.host_port)
                    };
                    link.shared
                        .front
                        .event(&format!("Opening forwarded connection to {host}:{port}"));
                    let channel = link
                        .handle
                        .channel_open_direct_tcpip(
                            host,
                            port.into(),
                            from.ip().to_string(),
                            from.port().into(),
                        )
                        .await?;
                    copy_bidirectional(&mut channel.into_stream(), &mut socket).await?;
                    Ok(())
                });
            }
        });
        tasks.push(task.abort_handle());
    }
    Ok(tasks)
}
/// Opens the forwarded ports of the settings and closes the ones no longer there.
async fn open_tunnels(c: &Connection, o: &Options) {
    let front = &c.shared.front;
    let old: Vec<_> = {
        let mut open = c.shared.tunnels.lock().unwrap();
        let gone = |t: &String| !o.tunnels.contains(t);
        open.extract_if(|t, _| gone(t)).collect()
    };
    for (text, tasks) in old {
        for task in tasks {
            task.abort();
        }
        if let Ok(t) = Tunnel::parse(&text)
            && t.kind == 'R'
        {
            let address = remote_address(&t, o.remote_any);
            let _ = c.handle.cancel_tcpip_forward(address, t.port.into()).await;
            c.shared.remote.lock().unwrap().remove(&t.port.into());
        }
        front.event(&format!("Port forwarding cancelled: {text}"));
    }
    for text in &o.tunnels {
        if c.shared.tunnels.lock().unwrap().contains_key(text) {
            continue;
        }
        let opened = async {
            let t = Tunnel::parse(text)?;
            if t.kind != 'R' {
                return listen(c, t, o.local_any).await;
            }
            let address = remote_address(&t, o.remote_any).to_string();
            let port = c.handle.tcpip_forward(address, t.port.into()).await?;
            let port = if port == 0 { t.port.into() } else { port };
            let target = if t.host.is_empty() {
                Target::Socks
            } else {
                Target::Address(t.host, t.host_port)
            };
            c.shared.remote.lock().unwrap().insert(port, target);
            Ok(vec![])
        };
        match opened.await {
            Ok(tasks) => {
                let mut open = c.shared.tunnels.lock().unwrap();
                open.insert(text.clone(), tasks);
                front.event(&format!("Port forwarding enabled: {text}"));
            }
            Err(e) => {
                front.event(&format!("Port forwarding {text} failed: {e:#}"));
                front.show(&format!("Port forwarding {text} failed: {e:#}\r\n"));
            }
        }
    }
}

/// Terminal modes, with their protocol number and whether they hold a character.
pub const MODES: &[(&str, u8, bool)] = &[
    ("INTR", 1, true),
    ("QUIT", 2, true),
    ("ERASE", 3, true),
    ("KILL", 4, true),
    ("EOF", 5, true),
    ("EOL", 6, true),
    ("EOL2", 7, true),
    ("START", 8, true),
    ("STOP", 9, true),
    ("SUSP", 10, true),
    ("DSUSP", 11, true),
    ("REPRINT", 12, true),
    ("WERASE", 13, true),
    ("LNEXT", 14, true),
    ("FLUSH", 15, true),
    ("SWTCH", 16, true),
    ("STATUS", 17, true),
    ("DISCARD", 18, true),
    ("IGNPAR", 30, false),
    ("PARMRK", 31, false),
    ("INPCK", 32, false),
    ("ISTRIP", 33, false),
    ("INLCR", 34, false),
    ("IGNCR", 35, false),
    ("ICRNL", 36, false),
    ("IUCLC", 37, false),
    ("IXON", 38, false),
    ("IXANY", 39, false),
    ("IXOFF", 40, false),
    ("IMAXBEL", 41, false),
    ("IUTF8", 42, false),
    ("ISIG", 50, false),
    ("ICANON", 51, false),
    ("XCASE", 52, false),
    ("ECHO", 53, false),
    ("ECHOE", 54, false),
    ("ECHOK", 55, false),
    ("ECHONL", 56, false),
    ("NOFLSH", 57, false),
    ("TOSTOP", 58, false),
    ("IEXTEN", 59, false),
    ("ECHOCTL", 60, false),
    ("ECHOKE", 61, false),
    ("PENDIN", 62, false),
    ("OPOST", 70, false),
    ("OLCUC", 71, false),
    ("ONLCR", 72, false),
    ("OCRNL", 73, false),
    ("ONOCR", 74, false),
    ("ONLRET", 75, false),
    ("CS7", 90, false),
    ("CS8", 91, false),
    ("PARENB", 92, false),
    ("PARODD", 93, false),
];
/// Reads a mode value: `^C`, `yes`, `no`, `undef`, one character or a number.
pub fn mode_value(text: &str, character: bool) -> Option<u32> {
    let text = text.trim();
    if !character {
        return match text.to_ascii_lowercase().as_str() {
            "yes" | "on" | "true" | "1" => Some(1),
            "no" | "off" | "false" | "0" => Some(0),
            _ => None,
        };
    }
    let b = text.as_bytes();
    match b {
        [] => Some(255),
        _ if text.eq_ignore_ascii_case("undef") => Some(255),
        b"^?" => Some(127),
        [b'^', c] => Some(u32::from(c.to_ascii_uppercase() ^ 64)),
        [c] if !c.is_ascii_digit() => Some(u32::from(*c)),
        _ => text.parse().ok().filter(|n| *n < 256),
    }
}
/// Builds the list sent with the terminal request. `A` in a saved session means
/// automatic, `N` nothing, and `V` is followed by the value.
fn terminal_modes(o: &Options) -> Vec<(Pty, u32)> {
    let mut out = vec![];
    for (name, code, character) in MODES {
        let saved = o.modes.get(*name).map_or("A", String::as_str);
        let value = match saved.split_at_checked(1) {
            Some(("V", value)) => mode_value(value, *character),
            Some(("N", _)) => None,
            _ => match *name {
                "ERASE" => Some(if o.backspace { 8 } else { 127 }),
                "IUTF8" => Some(o.charset.eq_ignore_ascii_case("UTF-8") as u32),
                _ => None,
            },
        };
        if let (Some(value), Some(code)) = (value, Pty::from_u8(*code)) {
            out.push((code, value));
        }
    }
    let mut speeds = o
        .speeds
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(38400));
    let input: u32 = speeds.next().unwrap_or(38400);
    out.push((Pty::TTY_OP_ISPEED, input));
    out.push((Pty::TTY_OP_OSPEED, speeds.next().unwrap_or(input)));
    out
}
pub(crate) async fn accepted(
    ch: &mut russh::Channel<Msg>,
    early: &mut Vec<ChannelMsg>,
) -> Result<bool> {
    loop {
        match ch.wait().await {
            Some(ChannelMsg::Success) => return Ok(true),
            Some(ChannelMsg::Failure) => return Ok(false),
            Some(ChannelMsg::Close) | None => bail!("The server closed the session channel"),
            Some(other) => early.push(other),
        }
    }
}

pub async fn run(
    p: Profile,
    front: Arc<dyn Front>,
    mut size: (u16, u16),
    mut input: UnboundedReceiver<Input>,
    emit: Emit<'_>,
) -> Result<Option<i32>> {
    let o = &p.options;
    let c = connect(&p, &front).await?;
    let f = front.clone();
    tokio::task::spawn_blocking(move || f.logged_in()).await?;
    open_tunnels(&c, o).await;
    // Sizes that arrived during the login matter; anything else typed early is kept
    let mut waiting = vec![];
    while let Ok(item) = input.try_recv() {
        match item {
            Input::Size(w, h) => size = (w, h),
            other => waiting.push(other),
        }
    }
    if o.no_shell && p.connect_to.is_empty() {
        emit(Output::Ready)?;
        loop {
            tokio::select! {
                item = input.recv() => match item {
                    None => break,
                    Some(Input::Special(Special::Rekey)) => c.handle.rekey_soon().await?,
                    Some(Input::Options(o)) => open_tunnels(&c, &o).await,
                    Some(_) => {}
                },
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    if c.handle.is_closed() {
                        bail!(c.failure().unwrap_or("Connection closed".into()));
                    }
                }
            }
        }
        return Ok(None);
    }
    let mut early = vec![];
    let mut pty = false;
    let mut ch = if p.connect_to.is_empty() {
        let mut ch = c.handle.channel_open_session().await?;
        if o.x11 {
            let (cookie, screen) = c.x11()?;
            ch.request_x11(true, false, "MIT-MAGIC-COOKIE-1", cookie, screen)
                .await?;
            if accepted(&mut ch, &mut early).await? {
                front.event("X11 forwarding enabled");
            } else {
                *c.shared.x11.lock().unwrap() = None;
                front.event("X11 forwarding refused");
            }
        }
        if o.agent_forward {
            c.shared.agent.store(true, Ordering::SeqCst);
            ch.agent_forward(true).await?;
            if accepted(&mut ch, &mut early).await? {
                front.event("Agent forwarding enabled");
            } else {
                c.shared.agent.store(false, Ordering::SeqCst);
                front.event("Agent forwarding refused");
            }
        }
        if !o.no_pty {
            let (w, h) = (size.0.into(), size.1.into());
            ch.request_pty(true, &o.terminal, w, h, 0, 0, &terminal_modes(o))
                .await?;
            pty = accepted(&mut ch, &mut early).await?;
            if !pty {
                front.event("Server refused to allocate a terminal");
                front.show("Server refused to allocate pty\r\n");
            }
        }
        for (name, value) in &o.env {
            ch.set_env(true, name.as_str(), value.as_str()).await?;
            if !accepted(&mut ch, &mut early).await? {
                front.event(&format!("Server refused environment variable {name}"));
            }
        }
        if o.command.is_empty() {
            ch.request_shell(true).await?;
        } else if o.subsystem {
            ch.request_subsystem(true, o.command.as_str()).await?;
        } else {
            ch.exec(true, o.command.as_str()).await?;
        }
        ensure!(
            accepted(&mut ch, &mut early).await?,
            "The server refused to start a shell or command"
        );
        ch
    } else {
        let (host, port) = split_port(&p.connect_to).context("Expected host:port after -nc")?;
        c.handle
            .channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0)
            .await?
    };
    let local = !pty && p.connect_to.is_empty();
    emit(Output::Mode {
        echo: local,
        edit: local,
    })?;
    emit(Output::Ready)?;
    let mut status = None;
    let mut early = early.into_iter();
    let mut waiting = waiting.into_iter();
    let mut finished = false;
    loop {
        let (message, item) = if let Some(message) = early.next() {
            (Some(message), None)
        } else if let Some(item) = waiting.next() {
            (None, Some(item))
        } else {
            tokio::select! {
                item = input.recv() => match item {
                    None => {
                        let _ = ch.close().await;
                        break;
                    }
                    item => (None, item),
                },
                message = ch.wait() => match message {
                    None => break,
                    message => (message, None),
                }
            }
        };
        match message {
            Some(ChannelMsg::Data { data }) => emit(Output::Data(data.to_vec()))?,
            Some(ChannelMsg::ExtendedData { data, .. }) => emit(Output::Error(data.to_vec()))?,
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                front.event(&format!("Server sent command exit status {exit_status}"));
                status = Some(exit_status as i32);
            }
            Some(ChannelMsg::ExitSignal {
                signal_name,
                error_message,
                ..
            }) => {
                front.event(&format!(
                    "Server exited on signal {signal_name:?} ({error_message})"
                ));
                status = Some(128);
            }
            Some(ChannelMsg::Close) => {
                finished = true;
                break;
            }
            _ => {}
        }
        match item {
            Some(Input::Data(v)) => {
                let n = v.len();
                ch.data_bytes(v).await?;
                crate::transport::sent(n);
            }
            Some(Input::Size(w, h)) if pty => {
                ch.window_change(w.into(), h.into(), 0, 0).await?;
            }
            Some(Input::Options(o)) => open_tunnels(&c, &o).await,
            Some(Input::Special(s)) => match s {
                Special::Eof => ch.eof().await?,
                Special::Eol => ch.data_bytes(vec![b'\r']).await?,
                Special::Rekey => c.handle.rekey_soon().await?,
                Special::Ignore => c.handle.send_keepalive(false).await?,
                Special::Signal(name) => ch.signal(signal(name)).await?,
                Special::Break => front.event("SSH break requests are not supported"),
                Special::Telnet(_) => {}
            },
            _ => {}
        }
    }
    if !finished && status.is_none() && c.handle.is_closed() {
        bail!(c.failure().unwrap_or("Connection closed".into()));
    }
    // Forwarded connections outlive the shell, as in PuTTY
    if finished && c.shared.open.load(Ordering::SeqCst) > 0 {
        front.event("The shell ended. Waiting for the forwarded connections to close");
        tokio::select! {
            _ = c.shared.idle() => {}
            _ = async { while input.recv().await.is_some() {} } => {}
        }
    }
    let _ = c
        .handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
    front.event("Connection closed");
    Ok(status)
}
fn signal(name: &str) -> Sig {
    match name {
        "INT" => Sig::INT,
        "TERM" => Sig::TERM,
        "KILL" => Sig::KILL,
        "QUIT" => Sig::QUIT,
        "HUP" => Sig::HUP,
        "ABRT" => Sig::ABRT,
        "ALRM" => Sig::ALRM,
        "FPE" => Sig::FPE,
        "ILL" => Sig::ILL,
        "PIPE" => Sig::PIPE,
        "SEGV" => Sig::SEGV,
        "USR1" => Sig::USR1,
        other => Sig::Custom(other.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Silent;
    use russh::client::Handler;
    fn random_key(a: Algorithm) -> Result<PublicKey> {
        Ok(keys::PrivateKey::random(&mut rand::rng(), a)?
            .public_key()
            .clone())
    }
    struct Fixed(Trust, Mutex<Vec<bool>>);
    impl Front for Fixed {
        fn ask(&self, _: &str, _: bool) -> Result<Zeroizing<String>> {
            bail!("unexpected question")
        }
        fn host_key(&self, _: &str, changed: bool) -> Trust {
            self.1.lock().unwrap().push(changed);
            self.0
        }
        fn confirm(&self, _: &str) -> bool {
            false
        }
        fn show(&self, _: &str) {}
    }
    fn client(front: Arc<dyn Front>, path: PathBuf) -> Client {
        Client {
            host: "test.invalid".into(),
            port: 2022,
            path,
            local: false,
            authorities: vec![],
            checked: false,
            shared: Arc::new(Shared {
                front,
                profile: Profile::default(),
                remote: Mutex::default(),
                tunnels: Mutex::default(),
                x11: Mutex::default(),
                agent: AtomicBool::new(false),
                open: AtomicUsize::new(0),
                changed: Notify::new(),
                failure: Mutex::default(),
            }),
        }
    }
    #[tokio::test]
    async fn trust_is_explicit_and_pinned() -> Result<()> {
        let wrap = |key: &PublicKey| PublicKeyOrCertificate::PublicKey {
            key: key.clone(),
            hash_alg: None,
        };
        let path = std::env::temp_dir().join(format!("rs-putty-hosts-{}", rand::random::<u64>()));
        std::fs::write(
            &path,
            "other.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ\n",
        )?;
        let (first, second) = (
            random_key(Algorithm::Ed25519)?,
            random_key(Algorithm::Ed25519)?,
        );
        let front = |t| Arc::new(Fixed(t, Mutex::default()));
        let no = front(Trust::Reject);
        assert!(
            client(no.clone(), path.clone())
                .check_server_key(&wrap(&first))
                .await
                .is_err()
        );
        let once = front(Trust::Once);
        assert!(
            client(once, path.clone())
                .check_server_key(&wrap(&first))
                .await?
        );
        let yes = front(Trust::Save);
        assert!(
            client(yes.clone(), path.clone())
                .check_server_key(&wrap(&first))
                .await?
        );
        // Known now, so nobody is asked
        assert!(
            client(no.clone(), path.clone())
                .check_server_key(&wrap(&first))
                .await?
        );
        assert_eq!(*no.1.lock().unwrap(), [false]);
        // A different key is reported as changed, and replaces the old one if accepted
        assert!(
            client(no.clone(), path.clone())
                .check_server_key(&wrap(&second))
                .await
                .is_err()
        );
        assert_eq!(*no.1.lock().unwrap(), [false, true]);
        assert!(
            client(yes, path.clone())
                .check_server_key(&wrap(&second))
                .await?
        );
        assert!(
            client(no.clone(), path.clone())
                .check_server_key(&wrap(&second))
                .await?
        );
        assert!(
            client(no, path.clone())
                .check_server_key(&wrap(&first))
                .await
                .is_err()
        );
        let text = std::fs::read_to_string(&path)?;
        assert_eq!(text.lines().count(), 2);
        assert!(text.starts_with("other.example "));
        std::fs::remove_file(path)?;
        Ok(())
    }
    /// A server in memory that asks for a password, or for a password and then a code.
    struct Guard {
        both: bool,
        password: bool,
    }
    impl russh::server::Handler for Guard {
        type Error = anyhow::Error;
        async fn auth_password(&mut self, _: &str, secret: &str) -> Result<russh::server::Auth> {
            use russh::server::Auth;
            self.password = secret == "clave ñ";
            Ok(match (self.password, self.both) {
                (true, false) => Auth::Accept,
                (true, true) => Auth::Reject {
                    proceed_with_methods: Some(MethodSet::from(
                        &[MethodKind::KeyboardInteractive][..],
                    )),
                    partial_success: true,
                },
                // Like OpenSSH, let the same method be tried again
                _ => Auth::Reject {
                    proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                    partial_success: false,
                },
            })
        }
        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _: &str,
            _: &str,
            response: Option<russh::server::Response<'a>>,
        ) -> Result<russh::server::Auth> {
            use russh::server::Auth;
            let Some(mut answers) = response else {
                return Ok(Auth::Partial {
                    name: "Second step".into(),
                    instructions: "Look at your phone".into(),
                    prompts: vec![("Code: ".into(), true), ("PIN: ".into(), false)].into(),
                });
            };
            let right = answers.next().as_deref() == Some(b"123456")
                && answers.next().as_deref() == Some(b"99");
            Ok(if right && self.password {
                Auth::Accept
            } else {
                Auth::reject()
            })
        }
    }
    /// Answers the questions in order and writes down everything that is shown.
    struct Script(Mutex<Vec<&'static str>>, Mutex<Vec<String>>);
    impl Front for Script {
        fn ask(&self, label: &str, echo: bool) -> Result<Zeroizing<String>> {
            self.1.lock().unwrap().push(format!("{label}{echo}"));
            let mut left = self.0.lock().unwrap();
            ensure!(!left.is_empty(), "no more answers");
            Ok(Zeroizing::new(left.remove(0).into()))
        }
        fn host_key(&self, _: &str, _: bool) -> Trust {
            Trust::Once
        }
        fn confirm(&self, _: &str) -> bool {
            false
        }
        fn show(&self, text: &str) {
            self.1.lock().unwrap().push(text.trim_end().into());
        }
    }
    async fn guarded(
        both: bool,
        given: &str,
        answers: &[&'static str],
    ) -> Result<(Result<String>, Vec<String>)> {
        let mut methods = vec![MethodKind::Password];
        if both {
            methods.push(MethodKind::PublicKey);
        }
        let config = russh::server::Config {
            keys: vec![keys::PrivateKey::random(
                &mut rand::rng(),
                Algorithm::Ed25519,
            )?],
            methods: MethodSet::from(&methods[..]),
            auth_rejection_time: Duration::ZERO,
            ..Default::default()
        };
        let (near, far) = tokio::io::duplex(65536);
        let guard = Guard {
            both,
            password: false,
        };
        let server = tokio::spawn(russh::server::run_stream(Arc::new(config), far, guard));
        let script = Arc::new(Script(Mutex::new(answers.to_vec()), Mutex::default()));
        let front: Arc<dyn Front> = script.clone();
        let path = std::env::temp_dir().join(format!("rs-putty-hosts-{}", rand::random::<u64>()));
        std::fs::File::create(&path)?;
        let mut handle = client::connect_stream(
            Arc::new(client::Config::default()),
            near,
            client(front.clone(), path.clone()),
        )
        .await?;
        let p = Profile {
            host: "test.invalid".into(),
            user: "ana".into(),
            password: Zeroizing::new(given.into()),
            ..Default::default()
        };
        let result = login(&mut handle, &p, &front).await;
        server.abort();
        std::fs::remove_file(path)?;
        let seen = script.1.lock().unwrap().clone();
        Ok((result, seen))
    }
    #[tokio::test]
    async fn passwords_and_questions() -> Result<()> {
        let question = "ana@test.invalid's password: false";
        // A wrong password is asked again
        let (result, seen) = guarded(false, "", &["mala", "clave ñ"]).await?;
        assert_eq!(result?, "ana");
        assert_eq!(seen, [question, "Access denied", question]);
        // The one of the command line is used first, and only once
        let (result, seen) = guarded(false, "clave ñ", &[]).await?;
        assert_eq!(result?, "ana");
        assert!(seen.is_empty());
        let (result, seen) = guarded(false, "mala", &["clave ñ"]).await?;
        assert_eq!(result?, "ana");
        assert_eq!(seen, ["Access denied", question]);
        // Password and then a code, with one visible and one hidden question
        let (result, seen) = guarded(true, "", &["clave ñ", "123456", "99"]).await?;
        assert_eq!(result?, "ana");
        assert_eq!(
            seen,
            [
                question,
                "Further authentication required",
                "Second step",
                "Look at your phone",
                "Code: true",
                "PIN: false"
            ]
        );
        let (result, _) = guarded(true, "", &["clave ñ", "000000", "99"]).await?;
        assert!(result.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn host_certificates() -> Result<()> {
        let mut rng = rand::rng();
        let ca = keys::PrivateKey::random(&mut rng, Algorithm::Ed25519)?;
        let host = random_key(Algorithm::Ed25519)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let mut b = ssh_key::certificate::Builder::new_with_random_nonce(
            &mut rng,
            host.key_data().clone(),
            now - 60,
            now + 3600,
        )?;
        b.cert_type(ssh_key::certificate::CertType::Host)?;
        b.valid_principal("test.invalid")?;
        let cert = PublicKeyOrCertificate::Certificate(b.sign(&ca)?);
        let mut c = client(Arc::new(Silent), "unused".into());
        assert!(c.check_server_key(&cert).await.is_err());
        c.authorities = vec![Authority {
            name: "ca".into(),
            key: ca.public_key().to_openssh()?,
            hosts: "*.invalid && !port:22".into(),
        }];
        assert!(c.check_server_key(&cert).await?);
        c.authorities[0].hosts = "*.example".into();
        assert!(c.check_server_key(&cert).await.is_err());
        c.authorities[0].hosts = "*".into();
        c.host = "other.invalid".into();
        assert!(c.check_server_key(&cert).await.is_err());
        Ok(())
    }
    #[test]
    fn host_expressions() -> Result<()> {
        for (text, expected) in [
            ("*.example.com", true),
            ("*.example.com && port:22", false),
            ("port:2000-3000 && (nope || vm?.example.com)", true),
            ("!*.example.com || port:22", false),
        ] {
            assert_eq!(host_matches(text, "VM1.example.com", 2222)?, expected);
        }
        for bad in ["", "a &&", "(a", "a b", "port:x"] {
            assert!(host_matches(bad, "a", 1).is_err(), "{bad}");
        }
        Ok(())
    }
    #[test]
    fn accepted_keys() -> Result<()> {
        let key = random_key(Algorithm::Ed25519)?;
        let sha = key.fingerprint(HashAlg::Sha256).to_string();
        for entry in [sha.clone(), hex_md5(&key), key.to_openssh()?] {
            assert!(accepts(&entry, &key), "{entry}");
            assert!(valid_accept_entry(&entry), "{entry}");
            assert!(!accepts(&entry, &random_key(Algorithm::Ed25519)?));
        }
        assert!(!valid_accept_entry("hello"));
        Ok(())
    }
    #[test]
    fn tunnels() -> Result<()> {
        let t = Tunnel::parse("4L0.0.0.0:8080=[::1]:80")?;
        assert_eq!((t.family, t.kind, t.port, t.host_port), (1, 'L', 8080, 80));
        assert_eq!((t.address.as_str(), t.host.as_str()), ("0.0.0.0", "::1"));
        assert_eq!(Tunnel::parse("D1080")?.kind, 'D');
        for bad in ["L80", "X1=a:1", "Lx=a:1", "L80=host", "D0"] {
            assert!(Tunnel::parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }
    #[test]
    fn preference_lists() {
        let saved = vec!["aes-gcm".into(), WARN.into(), "gone".into(), "aes".into()];
        let order = complete_order(&saved, CIPHERS);
        assert_eq!(order, ["aes-gcm", "chacha20", WARN, "aes", "3des"]);
        assert!(below_warning(&saved, CIPHERS, |id| id == "aes"));
        assert!(!below_warning(&saved, CIPHERS, |id| id == "chacha20"));
        let o = Options {
            ciphers: saved,
            ..Default::default()
        };
        assert_eq!(preferred(&o, &[], false).cipher[0], cipher::AES_256_GCM);
        assert_eq!(parse_size("2M").unwrap(), 2 << 20);
        assert!(parse_size("2X").is_err());
    }
    #[test]
    fn modes_and_x11() -> Result<()> {
        let mut o = Options::default();
        o.modes.insert("INTR".into(), "V^A".into());
        o.modes.insert("ECHO".into(), "Vno".into());
        o.modes.insert("ERASE".into(), "N".into());
        let modes = terminal_modes(&o);
        assert!(modes.contains(&(Pty::VINTR, 1)) && modes.contains(&(Pty::ECHO, 0)));
        assert!(!modes.iter().any(|(m, _)| *m == Pty::VERASE));
        assert_eq!(mode_value("^?", true), Some(127));
        assert_eq!(mode_value("maybe", false), None);

        let mut file = vec![1, 0];
        for part in [
            &b"host"[..],
            b"0",
            b"MIT-MAGIC-COOKIE-1",
            b"real-cookie-1234",
        ] {
            file.extend((part.len() as u16).to_be_bytes());
            file.extend(part);
        }
        assert!(read_authority(&file, 1).is_none());
        let x = X11 {
            host: "localhost".into(),
            port: 6000,
            screen: 0,
            fake: vec![7; 16],
            real: read_authority(&file, 0),
        };
        let mut hello = b"l\0\x0b\0\0\0\x12\0\x10\0\0\0MIT-MAGIC-COOKIE-1\0\0".to_vec();
        hello.extend([7; 16]);
        let sent = x.translate(&hello)?;
        assert!(sent.ends_with(b"real-cookie-1234"));
        *hello.last_mut().unwrap() = 8;
        assert!(x.translate(&hello).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn socks_server() -> Result<()> {
        let (mut a, mut b) = tokio::io::duplex(256);
        a.write_all(b"\x05\x01\x00\x05\x01\x00\x03\x04host\x00\x50")
            .await?;
        assert_eq!(socks_request(&mut b).await?, ("host".into(), 80));
        a.write_all(b"\x04\x01\x00\x16\0\0\0\x01me\0vm\0").await?;
        assert_eq!(socks_request(&mut b).await?, ("vm".into(), 22));
        a.write_all(b"\x04\x01\x00\x16\x7f\0\0\x01me\0").await?;
        assert_eq!(socks_request(&mut b).await?, ("127.0.0.1".into(), 22));
        Ok(())
    }
}
