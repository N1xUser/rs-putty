use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
pub mod agent;
pub mod bidi;
pub mod charset;
pub mod cli;
pub mod cmdline;
pub mod console;
pub mod dialog;
mod files;
mod gssapi;
pub mod keygen;
mod keys;
pub mod ldisc;
pub mod logging;
pub mod net;
mod pipe;
mod plugin;
mod render;
mod share;
pub mod ssh;
pub mod terminal;
pub mod theme;
pub mod transport;
pub mod window;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_SESSION: &str = "Default Settings";

/// Shows an error in a message box and ends the program.
pub fn fail(title: &str, text: &str) -> ! {
    dialog::notify(std::ptr::null_mut(), title, text, true);
    std::process::exit(1)
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Raw,
    Serial,
    Rlogin,
    Supdup,
}
impl Protocol {
    pub fn default_port(self) -> u32 {
        match self {
            Self::Ssh => 22,
            Self::Telnet => 23,
            Self::Rlogin => 513,
            Self::Supdup => 95,
            Self::Raw => 0,
            Self::Serial => 9600,
        }
    }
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
    /// Password given on the command line. It is never saved.
    #[serde(skip)]
    pub password: zeroize::Zeroizing<String>,
    /// Destination of `-nc`: the session talks to this address instead of a shell.
    #[serde(skip)]
    pub connect_to: String,
}

/// Earlier versions stored a yes/no answer where there is now a list of choices.
fn choice<'de, D: Deserializer<'de>>(d: D, yes: u8) -> Result<u8, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Old(bool),
        New(u8),
    }
    Ok(match Either::deserialize(d)? {
        Either::Old(value) => value as u8 * yes,
        Either::New(value) => value,
    })
}
fn log_choice<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    choice(d, 2)
}
/// Stop bits were a number before 1.5 became available.
fn stop_choice<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Old(u8),
        New(String),
    }
    Ok(match Either::deserialize(d)? {
        Either::Old(value) => value.to_string(),
        Either::New(value) => value,
    })
}
fn bell_choice<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    choice(d, 1)
}

macro_rules! options {
    ($($(#[$meta:meta])* $name:ident: $kind:ty = $value:expr,)*) => {
        /// Every session option. The names are also the `key` values in `panels.json`.
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
        #[serde(default)]
        pub struct Options { $($(#[$meta])* pub $name: $kind,)* }
        impl Default for Options {
            fn default() -> Self { Self { $($name: $value,)* } }
        }
    };
}
options! {
    // Session and logging
    close: u8 = 2,
    #[serde(deserialize_with = "log_choice")]
    log: u8 = 0,
    logfile: String = "rs-putty.log".into(),
    log_mode: u8 = 2,
    header: bool = true,
    flush: bool = true,
    // Terminal
    wrap: bool = true,
    origin: bool = false,
    crlf: bool = false,
    lfcr: bool = false,
    erase_colour: bool = true,
    blink_text: bool = false,
    answerback: String = "rs-putty".into(),
    echo: u8 = 0,
    edit: u8 = 0,
    printer: String = String::new(),
    // Keyboard
    backspace: bool = false,
    home_end: u8 = 0,
    fkeys: u8 = 0,
    sharrow: u8 = 0,
    app_cursor: u8 = 0,
    keypad: u8 = 0,
    compose: bool = false,
    ctrl_alt: bool = true,
    // Bell
    #[serde(deserialize_with = "bell_choice")]
    bell: u8 = 1,
    bell_file: String = String::new(),
    bell_taskbar: u8 = 0,
    bell_overload: bool = true,
    bell_count: u32 = 5,
    bell_seconds: u32 = 2,
    bell_silence: u32 = 5,
    // Features
    no_app_cursor: bool = false,
    no_app_keypad: bool = false,
    no_mouse: bool = false,
    no_resize: bool = false,
    no_alt_screen: bool = false,
    no_title: bool = false,
    title_query: u8 = 1,
    no_clear_scrollback: bool = false,
    no_backspace: bool = false,
    no_charset: bool = false,
    no_shaping: bool = false,
    no_bidi: bool = false,
    no_bracketed: bool = false,
    // Window
    cols: u16 = 80,
    rows: u16 = 24,
    resize: u8 = 0,
    scrollback: u32 = 2000,
    scrollbar: bool = true,
    scrollbar_full: bool = false,
    scroll_key: bool = false,
    scroll_output: bool = true,
    erase_scroll: bool = true,
    cursor: u8 = 0,
    blink: bool = false,
    font: String = "Courier New".into(),
    font_size: u32 = 10,
    font_bold: bool = false,
    font_variable: bool = false,
    font_quality: u8 = 3,
    hide_pointer: bool = false,
    gap: u32 = 8,
    /// How solid the background is, in percent.
    opacity: u8 = 87,
    /// What Windows puts behind the window: nothing, acrylic or mica.
    backdrop: u8 = 0,
    ligatures: bool = true,
    /// Lines, blocks and similar shapes that the program draws itself.
    own_shapes: bool = true,
    /// Characters that form one symbol share its columns.
    graphemes: bool = true,
    /// Long lines are broken again when the width changes.
    reflow: bool = true,
    sunken: bool = false,
    title: String = String::new(),
    separate_titles: bool = false,
    warn_close: bool = true,
    alt_f4: bool = true,
    alt_space: bool = false,
    alt_only: bool = false,
    on_top: bool = false,
    alt_enter: bool = false,
    windows_terminal: bool = false,
    charset: String = "UTF-8".into(),
    cjk_wide: bool = false,
    caps_cyrillic: bool = false,
    line_draw: u8 = 0,
    copy_lqqqk: bool = false,
    utf8_line_draw: bool = false,
    // Selection and colours
    mouse: u8 = 1,
    shift_override: bool = true,
    rect_select: u8 = 0,
    auto_copy: bool = true,
    mouse_paste: u8 = 2,
    ins_paste: u8 = 2,
    cv_paste: u8 = 2,
    paste_controls: bool = false,
    classes: Vec<u8> = terminal::default_classes(),
    rtf: bool = false,
    ansi_colours: bool = true,
    colours_256: bool = true,
    true_colour: bool = true,
    bold: u8 = 1,
    system_colours: bool = false,
    palette: Vec<[u8; 3]> = terminal::PALETTE.to_vec(),
    // Connection
    keepalive: u64 = 0,
    nodelay: bool = true,
    tcp_keepalive: bool = false,
    family: u8 = 0,
    logical_host: String = String::new(),
    pre_command: String = String::new(),
    system_user: bool = false,
    terminal: String = "xterm-256color".into(),
    speeds: String = "38400,38400".into(),
    env: Vec<(String, String)> = vec![],
    // Proxy
    proxy: u8 = 0,
    proxy_host: String = "proxy".into(),
    proxy_port: u16 = 80,
    proxy_exclude: String = String::new(),
    proxy_local: bool = false,
    proxy_dns: u8 = 1,
    proxy_user: String = String::new(),
    proxy_password: String = String::new(),
    proxy_command: String = "connect %host %port\\n".into(),
    proxy_log: u8 = 0,
    // SSH
    command: String = String::new(),
    no_shell: bool = false,
    subsystem: bool = false,
    compression: bool = false,
    share: bool = false,
    share_upstream: bool = true,
    share_downstream: bool = true,
    kex: Vec<String> = ssh::default_order(ssh::KEX),
    rekey_minutes: u32 = 60,
    rekey_data: String = "1G".into(),
    host_key_order: Vec<String> = ssh::default_order(ssh::HOST_KEYS),
    prefer_known: bool = true,
    accept_keys: Vec<String> = vec![],
    ciphers: Vec<String> = ssh::default_order(ssh::CIPHERS),
    banner: bool = true,
    no_auth: bool = false,
    no_trivial: bool = false,
    interactive: bool = true,
    agent_forward: bool = false,
    change_user: bool = false,
    certificate: String = String::new(),
    plugin: String = String::new(),
    gssapi: bool = true,
    gssapi_delegate: bool = false,
    no_pty: bool = false,
    modes: BTreeMap<String, String> = BTreeMap::new(),
    x11: bool = false,
    x11_display: String = String::new(),
    x11_authority: String = String::new(),
    local_any: bool = false,
    remote_any: bool = false,
    tunnels: Vec<String> = vec![],
    wait_greeting: u8 = 0,
    // Serial
    data_bits: u8 = 8,
    #[serde(deserialize_with = "stop_choice")]
    stop_bits: String = "1".into(),
    parity: u8 = 0,
    flow: u8 = 0,
    // Telnet, Rlogin and SUPDUP
    rfc_environ: u8 = 0,
    telnet_active: u8 = 1,
    telnet_keys: bool = false,
    telnet_newline: bool = true,
    local_user: String = String::new(),
    supdup_location: String = "The Internet".into(),
    supdup_charset: u8 = 0,
    supdup_more: bool = false,
    supdup_scroll: bool = false,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            user: std::env::var("USERNAME").unwrap_or_default(),
            key: String::new(),
            protocol: Protocol::Ssh,
            agent: true,
            options: Options::default(),
            password: Default::default(),
            connect_to: String::new(),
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
            ensure!(self.port > 0, "Enter a serial line and its speed in baud.");
        } else {
            ensure!(
                (1..=65535).contains(&self.port),
                "The port must be between 1 and 65535."
            );
        }
        Ok(())
    }
    /// Splits `user@host` and removes the brackets around an IPv6 address.
    pub fn split_host(&mut self) {
        let host = self.host.trim().to_string();
        let host = match host.rsplit_once('@') {
            Some((user, rest)) if self.protocol != Protocol::Serial => {
                self.user = user.into();
                rest.to_string()
            }
            _ => host,
        };
        self.host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(&host)
            .to_string();
    }
    /// The name and port used to look up the host key.
    pub fn logical(&self) -> (String, u16) {
        let name = self.options.logical_host.trim();
        if name.is_empty() {
            return (self.host.to_ascii_lowercase(), self.port as u16);
        }
        if let Some((host, port)) = name.rsplit_once(':')
            && !host.contains(':')
            && let Ok(port) = port.parse()
        {
            return (host.to_ascii_lowercase(), port);
        }
        let name = name.trim_start_matches('[').trim_end_matches(']');
        (name.to_ascii_lowercase(), 22)
    }
    pub fn window_title(&self) -> String {
        if self.options.title.is_empty() {
            format!("{} - RS-Putty", self.host)
        } else {
            self.options.title.clone()
        }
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
/// Replaces a file in one step, so an interrupted save keeps the original.
pub fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}
pub type Sessions = BTreeMap<String, Profile>;
pub fn blank_profile() -> Profile {
    Profile {
        user: String::new(),
        ..Profile::default()
    }
}
pub fn load_sessions() -> Result<Sessions> {
    let path = config_dir()?.join("sessions.json");
    let mut list: Sessions = if path.try_exists()? {
        serde_json::from_slice(&std::fs::read(&path)?)
            .with_context(|| format!("Could not read {}", path.display()))?
    } else {
        Sessions::new()
    };
    list.entry(DEFAULT_SESSION.into())
        .or_insert_with(blank_profile);
    Ok(list)
}
/// Saves every session. Proxy passwords are never written.
pub fn save_sessions(list: &Sessions) -> Result<()> {
    let mut list = list.clone();
    for profile in list.values_mut() {
        profile.options.proxy_password.clear();
    }
    write_file(
        &config_dir()?.join("sessions.json"),
        &serde_json::to_vec_pretty(&list)?,
    )
}
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_profiles() {
        for host in ["localhost", "::1", "vm.example.com"] {
            let p = Profile {
                host: host.into(),
                ..Profile::default()
            };
            assert!(p.validate().is_ok());
        }
        for host in ["", "user@host", "x,y", "x\nnew", "*"] {
            let p = Profile {
                host: host.into(),
                ..Profile::default()
            };
            assert!(p.validate().is_err());
        }
        let p = Profile {
            host: "COM12".into(),
            port: 115200,
            protocol: Protocol::Serial,
            ..Profile::default()
        };
        assert!(p.validate().is_ok());
    }
    #[test]
    fn host_forms() {
        let mut p = Profile {
            host: "ana@[::1]".into(),
            ..Profile::default()
        };
        p.split_host();
        assert_eq!((p.user.as_str(), p.host.as_str()), ("ana", "::1"));
        assert_eq!(p.logical(), ("::1".into(), 22));
        p.options.logical_host = "Real.Host:2200".into();
        assert_eq!(p.logical(), ("real.host".into(), 2200));
    }
    #[test]
    fn sessions_from_version_0_4() -> Result<()> {
        let p: Profile = serde_json::from_str(
            r#"{"host":"h","port":22,"user":"u","key":"","protocol":"Ssh","agent":false,
            "options":{"log":true,"bell":false,"stop_bits":2,"terminal":"vt100","echo":1}}"#,
        )?;
        assert_eq!((p.options.log, p.options.bell, p.options.echo), (2, 0, 1));
        assert_eq!(p.options.stop_bits, "2");
        assert_eq!(p.options.cols, 80);
        let again: Profile = serde_json::from_slice(&serde_json::to_vec(&p)?)?;
        assert_eq!(again.options, p.options);
        Ok(())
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
}
