use anyhow::{Context, Result, bail, ensure};
use russh::{
    client,
    keys::{
        self, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, agent::client::AgentClient,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;
pub mod cli;
pub mod console;
mod dialog;
pub mod theme;
pub mod transport;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Raw,
    Serial,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub host: String,
    pub port: u32,
    pub user: String,
    pub key: String,
    pub protocol: Protocol,
    #[serde(default)]
    pub agent: bool,
    #[serde(default)]
    pub options: Options,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub system_user: bool,
    pub terminal: String,
    pub command: String,
    pub no_pty: bool,
    pub close: u8,
    pub title: String,
    pub keepalive: u64,
    pub nodelay: bool,
    pub wrap: bool,
    pub crlf: bool,
    pub lfcr: bool,
    pub echo: u8,
    pub bell: bool,
    pub backspace: bool,
    pub cursor: u8,
    pub blink: bool,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: u8,
    pub flow: u8,
    pub telnet_newline: bool,
    pub log: bool,
    pub logfile: String,
    pub log_mode: u8,
    pub header: bool,
    pub flush: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            system_user: false,
            terminal: "xterm-256color".into(),
            command: String::new(),
            no_pty: false,
            close: 2,
            title: String::new(),
            keepalive: 0,
            nodelay: true,
            wrap: true,
            crlf: false,
            lfcr: false,
            echo: 0,
            bell: true,
            backspace: false,
            cursor: 0,
            blink: false,
            data_bits: 8,
            stop_bits: 1,
            parity: 0,
            flow: 0,
            telnet_newline: true,
            log: false,
            logfile: "rs-putty.log".into(),
            log_mode: 2,
            header: true,
            flush: true,
        }
    }
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            user: std::env::var("USERNAME").unwrap_or_default(),
            key: String::new(),
            protocol: Protocol::Ssh,
            agent: false,
            options: Options::default(),
        }
    }
}
impl Profile {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.host.is_empty()
                && self.host.len() <= 255
                && !self
                    .host
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || ",|*?@[]".contains(c)),
            "Enter a host name or IP address without the user name or port."
        );
        if self.protocol == Protocol::Serial {
            let name = self.host.to_ascii_uppercase();
            ensure!(
                name.strip_prefix("COM")
                    .and_then(|s| s.parse::<u16>().ok())
                    .is_some_and(|n| n > 0)
                    && self.port > 0,
                "Enter a COM port and its speed in baud."
            );
        } else {
            ensure!(
                (1..=65535).contains(&self.port),
                "The port must be between 1 and 65535."
            );
        }
        ensure!(
            self.protocol != Protocol::Ssh || !self.user.trim().is_empty(),
            "The SSH user name is missing."
        );
        Ok(())
    }
}
pub fn config_dir() -> Result<PathBuf> {
    let base =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not available")?);
    let dir = base.join("rs-putty");
    migrate(&base.join("PuttyRust"), &dir)?;
    Ok(dir)
}
fn migrate(old: &Path, dir: &Path) -> Result<()> {
    let fresh = !dir.try_exists()?;
    std::fs::create_dir_all(dir)?;
    if fresh {
        for name in ["known_hosts", "sessions.json"] {
            if old.join(name).is_file() {
                std::fs::copy(old.join(name), dir.join(name))?;
            }
        }
    }
    Ok(())
}
pub type Confirm = Box<dyn Fn(&str) -> bool + Send + Sync>;
pub struct HostCheck {
    host: String,
    port: u16,
    confirm: Confirm,
    path: PathBuf,
}
impl client::Handler for HostCheck {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, server: &PublicKeyOrCertificate) -> Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server else {
            bail!("Host certificates are not supported")
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        let id = format!("{}:{}", self.host, self.port);
        let known = keys::known_hosts::known_host_keys_path(&self.host, self.port, &self.path)?;
        if !known.is_empty() {
            ensure!(
                known.iter().any(|(_, k)| k.key_data() == key.key_data()),
                "The host key for {id} has changed. Connection blocked. Fingerprint received: {fingerprint}"
            );
            return Ok(true);
        }
        ensure!(
            (self.confirm)(&format!(
                "New server {id}\n{}\n{fingerprint}\n\nCompare this fingerprint with the one your administrator gave you. Does it match, and do you want to save it?",
                key.algorithm()
            )),
            "Host key rejected"
        );
        keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, &self.path)?;
        Ok(true)
    }
}
pub const PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
pub type Session = client::Handle<HostCheck>;
pub async fn connect(profile: &Profile, secret: &str, confirm: Confirm) -> Result<Session> {
    connect_with(
        profile,
        || Ok(zeroize::Zeroizing::new(secret.to_string())),
        confirm,
    )
    .await
}
pub async fn connect_with(
    profile: &Profile,
    password: impl FnOnce() -> Result<zeroize::Zeroizing<String>>,
    confirm: Confirm,
) -> Result<Session> {
    profile.validate()?;
    let port = profile.port as u16;
    let host = profile.host.to_ascii_lowercase();
    let path = config_dir()?.join("known_hosts");
    if path.try_exists()? {
        std::fs::File::open(&path)?;
    }
    let handler = HostCheck {
        host: host.clone(),
        port,
        confirm,
        path,
    };
    let config = client::Config {
        keepalive_interval: (profile.options.keepalive > 0)
            .then(|| Duration::from_secs(profile.options.keepalive.min(86400))),
        ..Default::default()
    };
    let socket = timeout(
        Duration::from_secs(15),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    .context("Connection timed out")??;
    socket.set_nodelay(profile.options.nodelay)?;
    let mut session = timeout(
        Duration::from_secs(90),
        client::connect_stream(Arc::new(config), socket, handler),
    )
    .await??;
    let user = profile.user.as_str();
    let ok = if profile.agent {
        let mut agent = AgentClient::connect_named_pipe(PIPE)
            .await
            .context("Could not open the Windows OpenSSH agent")?;
        let mut success = false;
        let hash = session.best_supported_rsa_hash().await?.flatten();
        for id in agent.request_identities().await? {
            if session
                .authenticate_publickey_with(user, id.public_key().into_owned(), hash, &mut agent)
                .await?
                .success()
            {
                success = true;
                break;
            }
        }
        success
    } else if !profile.key.is_empty() {
        let secret = password()?;
        let key = keys::load_secret_key(
            &profile.key,
            (!secret.is_empty()).then_some(secret.as_str()),
        )
        .context("Could not open the OpenSSH private key")?;
        let hash = session.best_supported_rsa_hash().await?.flatten();
        session
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await?
            .success()
    } else {
        let secret = password()?;
        session
            .authenticate_password(user, secret.as_str())
            .await?
            .success()
    };
    ensure!(ok, "The server rejected SSH authentication.");
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::client::Handler;
    #[test]
    fn valid_profiles() {
        for host in ["localhost", "::1", "vm.example.com"] {
            assert!(
                Profile {
                    host: host.into(),
                    user: "a".into(),
                    ..Profile::default()
                }
                .validate()
                .is_ok()
            );
        }
        for host in ["", "user@host", "x,y", "x\nnew", "*"] {
            assert!(
                Profile {
                    host: host.into(),
                    ..Profile::default()
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Profile {
                host: "COM12".into(),
                port: 115200,
                protocol: Protocol::Serial,
                ..Profile::default()
            }
            .validate()
            .is_ok()
        );
    }
    #[test]
    fn previous_data_is_copied_once() -> Result<()> {
        let base = std::env::temp_dir().join(format!("rs-putty-migrate-{}", rand::random::<u64>()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(&old)?;
        std::fs::write(old.join("sessions.json"), "first")?;
        migrate(&old, &new)?;
        assert_eq!(std::fs::read_to_string(new.join("sessions.json"))?, "first");
        assert!(!new.join("known_hosts").exists());
        std::fs::write(old.join("sessions.json"), "second")?;
        migrate(&old, &new)?;
        assert_eq!(std::fs::read_to_string(new.join("sessions.json"))?, "first");
        std::fs::remove_dir_all(base)?;
        Ok(())
    }
    #[tokio::test]
    async fn trust_is_explicit_and_pinned() -> Result<()> {
        let key = || -> Result<_> {
            Ok(PublicKeyOrCertificate::PublicKey {
                key: keys::PrivateKey::random(&mut rand::rng(), keys::Algorithm::Ed25519)?
                    .public_key()
                    .clone(),
                hash_alg: None,
            })
        };
        let path = std::env::temp_dir().join(format!(
            "rs-putty-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut h = HostCheck {
            host: "test.invalid".into(),
            port: 2022,
            confirm: Box::new(|_| false),
            path: path.clone(),
        };
        let first = key()?;
        assert!(h.check_server_key(&first).await.is_err());
        assert!(!path.exists());
        h.confirm = Box::new(|_| true);
        assert!(h.check_server_key(&first).await?);
        h.confirm = Box::new(|_| panic!());
        assert!(h.check_server_key(&first).await?);
        assert!(h.check_server_key(&key()?).await.is_err());
        std::fs::remove_file(path)?;
        Ok(())
    }
}
