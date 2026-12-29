//! The session log file, in the five forms PuTTY offers.
use crate::{Profile, wide};
use anyhow::{Context, Result};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

pub const PRINTABLE: u8 = 1;
pub const ALL: u8 = 2;
pub const PACKETS: u8 = 3;
pub const RAW: u8 = 4;

pub fn now() -> SYSTEMTIME {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    t
}
pub fn stamp() -> String {
    let t = now();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
/// Replaces `&Y`, `&M`, `&D`, `&T`, `&H` and `&P` in a log file name.
pub fn file_name(pattern: &str, host: &str, port: u32, t: &SYSTEMTIME) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('y' | 'Y') => out += &format!("{:04}", t.wYear),
            Some('m' | 'M') => out += &format!("{:02}", t.wMonth),
            Some('d' | 'D') => out += &format!("{:02}", t.wDay),
            Some('t' | 'T') => out += &format!("{:02}{:02}{:02}", t.wHour, t.wMinute, t.wSecond),
            Some('h' | 'H') => out.extend(
                host.chars()
                    .map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }),
            ),
            Some('p' | 'P') => out += &port.to_string(),
            Some('&') => out.push('&'),
            Some(other) => out.extend(['&', other]),
            None => out.push('&'),
        }
    }
    out
}

pub struct Log {
    kind: u8,
    flush: bool,
    file: Mutex<File>,
}
impl Log {
    /// Opens the log. `ask` decides what to do with an existing file:
    /// overwrite it, append to it, or write no log.
    pub fn open(p: &Profile, ask: impl FnOnce(&str) -> Option<bool>) -> Result<Option<Arc<Self>>> {
        let o = &p.options;
        if o.log == 0 {
            return Ok(None);
        }
        let name = file_name(&o.logfile, &p.host, p.port, &now());
        let mut mode = OpenOptions::new();
        mode.write(true);
        if std::path::Path::new(&name).exists() {
            let overwrite = match o.log_mode {
                0 => Some(true),
                1 => Some(false),
                _ => ask(&name),
            };
            match overwrite {
                Some(true) => mode.truncate(true),
                Some(false) => mode.append(true),
                None => return Ok(None),
            };
        } else {
            mode.create_new(true);
        }
        let mut file = mode
            .open(&name)
            .with_context(|| format!("Could not open the log file {name}"))?;
        if o.header {
            let line = "=~".repeat(11);
            writeln!(file, "{line}= RS-Putty log {} {line}=\r", stamp())?;
        }
        let log = Arc::new(Self {
            kind: o.log,
            flush: o.flush,
            file: Mutex::new(file),
        });
        if o.log >= PACKETS {
            Packets::install(&log);
        }
        Ok(Some(log))
    }
    pub fn kind(&self) -> u8 {
        self.kind
    }
    fn write(&self, data: &[u8]) {
        let mut file = self.file.lock().unwrap();
        let _ = file.write_all(data);
        if self.flush {
            let _ = file.flush();
        }
    }
    /// Session output, exactly as the server sent it.
    pub fn output(&self, data: &[u8]) {
        if self.kind == ALL {
            self.write(data)
        }
    }
    /// Text after the terminal has removed the control sequences.
    pub fn printable(&self, text: &str) {
        if self.kind == PRINTABLE {
            self.write(text.as_bytes())
        }
    }
    pub fn event(&self, text: &str) {
        if self.kind >= PACKETS {
            self.write(format!("Event Log: {text}\r\n").as_bytes())
        }
    }
    /// Encrypted bytes on the wire, as a hexadecimal dump.
    pub fn raw(&self, incoming: bool, data: &[u8]) {
        if self.kind == RAW {
            let way = if incoming { "Incoming" } else { "Outgoing" };
            self.write(format!("{way} raw data at {}\r\n{}", stamp(), dump(data)).as_bytes());
        }
    }
}
fn dump(data: &[u8]) -> String {
    let mut out = String::new();
    for (i, row) in data.chunks(16).enumerate() {
        let hex: String = row.iter().map(|b| format!("{b:02x} ")).collect();
        let text: String = row
            .iter()
            .map(|b| match b {
                32..=126 => *b as char,
                _ => '.',
            })
            .collect();
        out += &format!("  {:08x}  {hex:<48} {text}\r\n", i * 16);
    }
    out
}

/// Receives the packet summaries that russh sends to the `log` crate.
struct Packets(Mutex<Weak<Log>>);
static LOGGER: OnceLock<Packets> = OnceLock::new();
impl Packets {
    fn install(target: &Arc<Log>) {
        let logger = LOGGER.get_or_init(|| Packets(Mutex::new(Weak::new())));
        *logger.0.lock().unwrap() = Arc::downgrade(target);
        let _ = log::set_logger(logger);
        log::set_max_level(log::LevelFilter::Debug);
    }
}
impl log::Log for Packets {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target().starts_with("russh") && m.level() <= log::Level::Debug
    }
    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let text = record.args().to_string();
        let line = if let Some(rest) = text.strip_prefix("> msg type ") {
            format!("Outgoing packet type {rest}")
        } else if let Some(rest) = text.strip_prefix("< msg type ") {
            format!("Incoming packet type {rest}")
        } else {
            return;
        };
        if let Some(log) = self.0.lock().unwrap().upgrade() {
            log.write(format!("{line}\r\n").as_bytes());
        }
    }
    fn flush(&self) {}
}

/// Asks whether to overwrite or extend an existing log file.
pub fn ask_existing(owner: windows_sys::Win32::Foundation::HWND, name: &str) -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let text = format!(
        "The session log file \"{name}\" already exists.\n\n\
         Yes: overwrite it with a new log.\nNo: append the new log to the end of it.\n\
         Cancel: do not log this session."
    );
    let answer = unsafe {
        MessageBoxW(
            owner,
            wide(&text).as_ptr(),
            wide("RS-Putty Log to File").as_ptr(),
            MB_ICONQUESTION | MB_YESNOCANCEL | MB_DEFBUTTON3 | MB_SETFOREGROUND,
        )
    };
    match answer {
        IDYES => Some(true),
        IDNO => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_dump() {
        let t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 1,
            wDay: 9,
            wHour: 7,
            wMinute: 5,
            wSecond: 3,
            ..Default::default()
        };
        assert_eq!(
            file_name("log-&Y&M&D-&T-&H-&P&&.txt", "::1", 22, &t),
            "log-20260109-070503-__1-22&.txt"
        );
        assert!(dump(b"AB\n").starts_with("  00000000  41 42 0a "));
        assert!(dump(b"AB\n").ends_with(" AB.\r\n"));
    }
}
