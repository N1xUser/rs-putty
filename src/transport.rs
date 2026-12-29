//! Runs one session over any protocol and moves data between it and the terminal.
use crate::{
    Options, Profile, Protocol,
    net::{self, Stream},
    ssh,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Commands that are not part of the typed text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Special {
    Break,
    Eof,
    Eol,
    /// Starts a new SSH key exchange.
    Rekey,
    /// Sends an SSH message that the server ignores.
    Ignore,
    Signal(&'static str),
    /// A Telnet command, by its code.
    Telnet(u8),
}
#[derive(Debug)]
pub enum Input {
    Data(Vec<u8>),
    Size(u16, u16),
    Special(Special),
    /// Settings changed in the middle of the session.
    Options(Box<Options>),
}
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// Hands over a block of a file or pipe, and waits while the network is slower.
pub fn send_block(tx: &UnboundedSender<Input>, data: &[u8]) -> bool {
    WAITING.fetch_add(data.len(), SeqCst);
    if tx.send(Input::Data(data.to_vec())).is_err() {
        return false;
    }
    while WAITING.load(SeqCst) > 1 << 20 && !tx.is_closed() {
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}
/// The session sent this many bytes.
pub(crate) fn sent(n: usize) {
    let _ = WAITING.fetch_update(SeqCst, SeqCst, |w| Some(w.saturating_sub(n)));
}
/// The person using the program gave up at a question.
#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("User aborted the login")
    }
}
impl std::error::Error for Cancelled {}
pub enum Output {
    /// The session accepts input.
    Ready,
    Data(Vec<u8>),
    /// Standard error of a remote command.
    Error(Vec<u8>),
    /// Whether the client should echo and edit the typed line.
    Mode {
        echo: bool,
        edit: bool,
    },
}
/// Answer to an unknown or changed host key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    Save,
    Once,
    Reject,
}
/// What a session needs from the person using it.
pub trait Front: Send + Sync + 'static {
    /// Asks for one line of text. Blocks until it is answered.
    fn ask(&self, label: &str, echo: bool) -> Result<Zeroizing<String>>;
    fn host_key(&self, question: &str, changed: bool) -> Trust;
    fn confirm(&self, question: &str) -> bool;
    /// Shows text in the terminal, such as the login banner.
    fn show(&self, text: &str);
    fn event(&self, _text: &str) {}
    /// The login ended, so the server controls the screen from now on.
    fn logged_in(&self) {}
    /// Bytes on the wire, for the raw data log.
    fn raw(&self, _incoming: bool, _data: &[u8]) {}
    fn wants_raw(&self) -> bool {
        false
    }
}
impl dyn Front {
    pub async fn prompt(self: &Arc<Self>, label: &str, echo: bool) -> Result<Zeroizing<String>> {
        let (this, label) = (self.clone(), label.to_string());
        tokio::task::spawn_blocking(move || this.ask(&label, echo)).await?
    }
}
/// Never asks anything and rejects every question.
pub struct Silent;
impl Front for Silent {
    fn ask(&self, label: &str, _: bool) -> Result<Zeroizing<String>> {
        anyhow::bail!("Cannot answer '{}' without a console", label.trim())
    }
    fn host_key(&self, _: &str, _: bool) -> Trust {
        Trust::Reject
    }
    fn confirm(&self, _: &str) -> bool {
        false
    }
    fn show(&self, _: &str) {}
}

/// Translates between the terminal and one of the simple TCP protocols.
trait Wire: Send {
    /// Data sent as soon as the connection opens.
    fn start(&mut self) -> Vec<u8> {
        vec![]
    }
    fn send(&mut self, data: Vec<u8>) -> Vec<u8> {
        data
    }
    fn size(&mut self, _w: u16, _h: u16) -> Vec<u8> {
        vec![]
    }
    fn special(&mut self, _s: &Special) -> Vec<u8> {
        vec![]
    }
    fn keepalive(&self) -> Vec<u8> {
        vec![]
    }
    /// Returns the text for the terminal and the reply for the server.
    fn receive(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        (data.to_vec(), vec![])
    }
    /// Whether the client should echo and edit.
    fn mode(&self) -> (bool, bool) {
        (false, false)
    }
}

struct Raw;
impl Wire for Raw {
    fn mode(&self) -> (bool, bool) {
        (true, true)
    }
}
struct SerialWire;
impl Wire for SerialWire {}

#[derive(Default)]
struct Rlogin {
    hello: Vec<u8>,
    seen: usize,
    resizable: bool,
    size: (u16, u16),
}
impl Rlogin {
    fn new(p: &Profile, size: (u16, u16)) -> Self {
        let o = &p.options;
        let local = if o.local_user.is_empty() {
            std::env::var("USERNAME").unwrap_or_default()
        } else {
            o.local_user.clone()
        };
        let speed = o.speeds.split(',').next().unwrap_or("38400");
        Self {
            hello: format!("\0{local}\0{}\0{}/{speed}\0", p.user, o.terminal).into_bytes(),
            size,
            ..Default::default()
        }
    }
    fn report(&self) -> Vec<u8> {
        let (w, h) = self.size;
        let mut out = b"\xff\xffss".to_vec();
        for n in [h, w, 0, 0] {
            out.extend(n.to_be_bytes());
        }
        out
    }
}
impl Wire for Rlogin {
    fn start(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.hello)
    }
    fn size(&mut self, w: u16, h: u16) -> Vec<u8> {
        self.size = (w, h);
        if self.resizable {
            self.report()
        } else {
            vec![]
        }
    }
    fn receive(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut text = vec![];
        let mut reply = vec![];
        for &b in data {
            // The server starts with a zero byte. Its request for window sizes is
            // urgent data, which arrives in line as byte 0x80 near the start.
            if self.seen == 0 && b == 0 {
            } else if self.seen < 64 && !self.resizable && b == 0x80 {
                self.resizable = true;
                reply = self.report();
            } else {
                text.push(b);
            }
            self.seen += 1;
        }
        (text, reply)
    }
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;
const TSPEED: u8 = 32;
const OLD_ENVIRON: u8 = 36;
const NEW_ENVIRON: u8 = 39;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Inactive,
    Requested,
    Active,
    Refused,
}
struct Telnet {
    active: bool,
    terminal: String,
    speeds: String,
    env: Vec<(String, String)>,
    rfc_environ: bool,
    size: (u16, u16),
    /// State of each option, for our side (`true`) and the server's.
    options: HashMap<(bool, u8), State>,
    parse: u8,
    sub: Vec<u8>,
    cr: bool,
}
impl Telnet {
    fn new(p: &Profile, size: (u16, u16)) -> Self {
        let o = &p.options;
        let mut env = o.env.clone();
        if !p.user.is_empty() {
            env.insert(0, ("USER".into(), p.user.clone()));
        }
        let ours = [NAWS, TTYPE, TSPEED, OLD_ENVIRON, NEW_ENVIRON, SGA, BINARY];
        let options = ours
            .into_iter()
            .map(|n| (true, n))
            .chain([ECHO, SGA, BINARY].map(|n| (false, n)))
            .map(|key| (key, State::Inactive))
            .collect();
        Self {
            active: o.telnet_active != 0,
            terminal: o.terminal.to_ascii_uppercase(),
            speeds: o.speeds.clone(),
            env,
            rfc_environ: o.rfc_environ == 1,
            size,
            options,
            parse: 0,
            sub: vec![],
            cr: false,
        }
    }
    fn is(&self, ours: bool, option: u8) -> bool {
        self.options.get(&(ours, option)) == Some(&State::Active)
    }
    fn window(&self) -> Vec<u8> {
        let mut out = vec![IAC, SB, NAWS];
        for b in [self.size.0, self.size.1].map(u16::to_be_bytes).concat() {
            out.push(b);
            if b == IAC {
                out.push(b)
            }
        }
        out.extend([IAC, SE]);
        out
    }
    /// Answers WILL, WONT, DO or DONT.
    fn negotiate(&mut self, command: u8, option: u8, reply: &mut Vec<u8>) {
        let ours = matches!(command, DO | DONT);
        let yes = matches!(command, DO | WILL);
        let (accept, refuse) = if ours { (WILL, WONT) } else { (DO, DONT) };
        let Some(state) = self.options.get_mut(&(ours, option)) else {
            if yes {
                reply.extend([IAC, refuse, option]);
            }
            return;
        };
        match (yes, *state) {
            (true, State::Requested) => *state = State::Active,
            (true, State::Inactive) => {
                *state = State::Active;
                reply.extend([IAC, accept, option]);
            }
            (true, State::Refused) => reply.extend([IAC, refuse, option]),
            (true, State::Active) => return,
            (false, State::Requested) => {
                *state = State::Refused;
                if ours && option == NEW_ENVIRON {
                    self.options.insert((true, OLD_ENVIRON), State::Requested);
                    reply.extend([IAC, WILL, OLD_ENVIRON]);
                }
            }
            (false, State::Active) => {
                *state = State::Inactive;
                reply.extend([IAC, refuse, option]);
            }
            (false, _) => {}
        }
        if yes && ours && option == NAWS {
            reply.extend(self.window());
        }
    }
    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        let sub = std::mem::take(&mut self.sub);
        match sub[..] {
            [TTYPE, 1, ..] => {
                reply.extend([IAC, SB, TTYPE, 0]);
                reply.extend(self.terminal.as_bytes());
                reply.extend([IAC, SE]);
            }
            [TSPEED, 1, ..] => {
                reply.extend([IAC, SB, TSPEED, 0]);
                reply.extend(self.speeds.as_bytes());
                reply.extend([IAC, SE]);
            }
            [option @ (OLD_ENVIRON | NEW_ENVIRON), 1, ..] => {
                let (var, value) = if option == NEW_ENVIRON || self.rfc_environ {
                    (0, 1)
                } else {
                    (1, 0)
                };
                reply.extend([IAC, SB, option, 0]);
                for (k, v) in &self.env {
                    for (kind, text) in [(var, k), (value, v)] {
                        reply.push(kind);
                        for &b in text.as_bytes() {
                            // Escape bytes that would read as separators
                            if b < 4 {
                                reply.push(2);
                            }
                            reply.push(b);
                        }
                    }
                }
                reply.extend([IAC, SE]);
            }
            _ => {}
        }
    }
}
impl Wire for Telnet {
    fn start(&mut self) -> Vec<u8> {
        if !self.active {
            return vec![];
        }
        let mut out = vec![];
        for (ours, option) in [
            (true, NAWS),
            (true, TSPEED),
            (true, TTYPE),
            (true, NEW_ENVIRON),
            (false, ECHO),
            (true, SGA),
            (false, SGA),
        ] {
            self.options.insert((ours, option), State::Requested);
            out.extend([IAC, if ours { WILL } else { DO }, option]);
        }
        out
    }
    fn send(&mut self, data: Vec<u8>) -> Vec<u8> {
        let binary = self.is(true, BINARY);
        let mut out = Vec::with_capacity(data.len());
        for b in data {
            out.push(b);
            match b {
                IAC => out.push(b),
                b'\r' if !binary => out.push(0),
                _ => {}
            }
        }
        out
    }
    fn size(&mut self, w: u16, h: u16) -> Vec<u8> {
        self.size = (w, h);
        if self.is(true, NAWS) {
            self.window()
        } else {
            vec![]
        }
    }
    fn special(&mut self, s: &Special) -> Vec<u8> {
        match s {
            Special::Break => vec![IAC, 243],
            Special::Eof => vec![IAC, 236],
            Special::Eol => b"\r\n".to_vec(),
            // Synch is a data mark
            Special::Telnet(code) => vec![IAC, *code],
            _ => vec![],
        }
    }
    fn keepalive(&self) -> Vec<u8> {
        vec![IAC, 241]
    }
    fn receive(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut text = vec![];
        let mut reply = vec![];
        for &b in data {
            let after_cr = std::mem::take(&mut self.cr);
            self.parse = match (self.parse, b) {
                (0, IAC) => IAC,
                (0, 0) if after_cr && !self.is(false, BINARY) => 0,
                (0, _) | (IAC, IAC) => {
                    text.push(b);
                    self.cr = b == b'\r';
                    0
                }
                (IAC, SB..=DONT) => b,
                (SB, IAC) => 1,
                (SB, _) => {
                    if self.sub.len() < 4096 {
                        self.sub.push(b);
                    }
                    SB
                }
                (1, SE) => {
                    self.subnegotiation(&mut reply);
                    0
                }
                (1, _) => {
                    self.sub.push(b);
                    SB
                }
                (command @ WILL..=DONT, _) => {
                    self.negotiate(command, b, &mut reply);
                    0
                }
                _ => 0,
            }
        }
        (text, reply)
    }
    fn mode(&self) -> (bool, bool) {
        (!self.is(false, ECHO), !self.is(false, SGA))
    }
}

const ITS: &str = "·↓αβ∧¬επλγδ↑±⊕∞∂⊂⊃∩∪∀∃⊗↔←→≠◊≤≥≡∨";
const WAITS: &str = "\0↓αβ∧¬επλ\0\0\0\0\0∞∂⊂⊃∩∪∀∃⊗↔_→~≠≤≥≡∨";
struct Supdup {
    charset: u8,
    more: bool,
    scroll: bool,
    location: String,
    size: (u16, u16),
    greeting: bool,
    located: bool,
    code: u8,
    args: Vec<u8>,
}
impl Supdup {
    fn new(o: &Options, size: (u16, u16)) -> Self {
        Self {
            charset: o.supdup_charset,
            more: o.supdup_more,
            scroll: o.supdup_scroll,
            location: o.supdup_location.clone(),
            size,
            greeting: true,
            located: false,
            code: 0,
            args: vec![],
        }
    }
    fn print(&self, b: u8, text: &mut Vec<u8>) {
        let mut put = |c: char| {
            if c != '\0' {
                text.extend(c.to_string().as_bytes())
            }
        };
        match (self.charset, b) {
            (0, 32..=126) => put(b as char),
            (0, _) => {}
            (1, 0..=31) => put(ITS.chars().nth(b as usize).unwrap_or('\0')),
            (1, 127) => put('∫'),
            (_, 0..=31) => put(WAITS.chars().nth(b as usize).unwrap_or('\0')),
            (2, 94) => put('↑'),
            (2, 95) => put('←'),
            (2, 125) => put('◊'),
            (2, 126) => put('}'),
            (2, 127) => {}
            _ => put(b as char),
        }
    }
    fn execute(&mut self, text: &mut Vec<u8>, reply: &mut Vec<u8>) {
        let a = |i: usize| self.args.get(i).copied().unwrap_or(0) as u32;
        let s = match self.code {
            0o200 => format!("\x1b[{};{}H", a(2) + 1, a(3) + 1),
            0o201 | 0o217 => format!("\x1b[{};{}H", a(0) + 1, a(1) + 1),
            0o202 => "\x1b[J".into(),
            0o203 => "\x1b[K".into(),
            0o204 => "\x1b[X".into(),
            0o207 => "\r\n\x1b[K".into(),
            0o211 => "\x08".into(),
            0o212 => "\n".into(),
            0o213 => "\r".into(),
            0o214 => {
                // Output reset: the reply carries the cursor position, which the
                // server sets again right after this command
                reply.extend([0o34, 0o20, 0, 0]);
                String::new()
            }
            0o215 => {
                text.extend(&self.args);
                String::new()
            }
            0o216 => "\x1b[C".into(),
            0o220 => "\x1b[2J\x1b[H".into(),
            0o221 => "\x07".into(),
            0o223 => format!("\x1b[{}L", a(0)),
            0o224 => format!("\x1b[{}M", a(0)),
            0o225 => format!("\x1b[{}@", a(0)),
            0o226 => format!("\x1b[{}P", a(0)),
            _ => String::new(),
        };
        text.extend(s.as_bytes());
        self.code = 0;
        self.args.clear();
    }
}
impl Wire for Supdup {
    fn start(&mut self) -> Vec<u8> {
        let mut options: u64 = 0o0040000000000 // selective erase
            | 0o0010000000000 // backspace
            | 0o0000400000000 // cursor up
            | 0o0000020000000 // lower case
            | 0o0000002000000 // line insert and delete
            | 0o0000001000000 // character insert and delete
            | 0o40 // intelligent terminal protocol
            | 0o10; // output resets
        if self.charset != 0 {
            options |= 0o0004000000000 | 0o0002000000000;
        }
        if self.more {
            options |= 0o0000200000000;
        }
        if self.scroll {
            options |= 0o0000100000000;
        }
        let words = [
            0o777773000000,
            7,
            options,
            self.size.1.into(),
            u64::from(self.size.0) - 1,
            1,
        ];
        words
            .into_iter()
            .flat_map(|w| (0..6).rev().map(move |i| (w >> (i * 6)) as u8 & 0o77))
            .collect()
    }
    fn send(&mut self, data: Vec<u8>) -> Vec<u8> {
        data.into_iter()
            .flat_map(|b| match b {
                0o34 => vec![0o34, 0o34],
                _ => vec![b & 0o177],
            })
            .collect()
    }
    fn receive(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut text = vec![];
        let mut reply = vec![];
        for &b in data {
            if self.greeting {
                if b == 0o210 {
                    self.greeting = false;
                } else {
                    text.push(b);
                }
                continue;
            }
            if self.code != 0 {
                self.args.push(b);
            } else if b >= 0o200 {
                self.code = b;
            } else {
                self.print(b, &mut text);
            }
            let needed = match self.code {
                0o200 => 4,
                0o201 | 0o217 => 2,
                0o215 | 0o223..=0o226 => 1,
                _ => 0,
            };
            if self.code != 0 && self.args.len() == needed {
                self.execute(&mut text, &mut reply);
            }
            if !self.located {
                self.located = true;
                reply.extend([0o300, 0o302]);
                reply.extend(self.location.as_bytes());
                reply.push(0);
            }
        }
        (text, reply)
    }
}

/// Opens a serial line with its own settings and returns it as a stream, with
/// the handle that is used to send a break.
fn serial(p: &Profile) -> Result<(Stream, isize)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::{
        Devices::Communication::*, Storage::FileSystem::FILE_FLAG_OVERLAPPED,
    };
    let name = if p.host.starts_with('\\') {
        p.host.clone()
    } else {
        format!(r"\\.\{}", p.host)
    };
    let dcb = line_settings(p.port, &p.options)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(&name)
        .with_context(|| format!("Unable to open serial line {}", p.host))?;
    let handle = file.into_raw_handle();
    unsafe {
        let mut current = DCB {
            DCBlength: size_of::<DCB>() as u32,
            ..Default::default()
        };
        ensure!(
            GetCommState(handle, &mut current) != 0,
            "{} is not a serial line",
            p.host
        );
        let new = DCB {
            XonLim: current.XonLim,
            XoffLim: current.XoffLim,
            ..dcb
        };
        ensure!(
            SetCommState(handle, &new) != 0,
            "The serial line does not accept this configuration"
        );
        // Reads finish as soon as any byte arrives
        let timeouts = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: u32::MAX,
            ReadTotalTimeoutConstant: u32::MAX - 1,
            ..Default::default()
        };
        ensure!(
            SetCommTimeouts(handle, &timeouts) != 0,
            "Unable to configure the serial timeouts"
        );
        // Tokio's named pipe works with any handle opened for overlapped access
        let stream = tokio::net::windows::named_pipe::NamedPipeClient::from_raw_handle(handle)?;
        Ok((Box::new(stream), handle as isize))
    }
}
fn line_settings(
    speed: u32,
    o: &Options,
) -> Result<windows_sys::Win32::Devices::Communication::DCB> {
    use windows_sys::Win32::Devices::Communication::*;
    ensure!((5..=8).contains(&o.data_bits), "Data bits must be 5 to 8");
    const BINARY_MODE: u32 = 1;
    let (dtr, rts) = (1 << 4, 1 << 12);
    let flow = match o.flow {
        1 => dtr | rts | 1 << 8 | 1 << 9,
        2 => dtr | 2 << 12 | 1 << 2,
        3 => 2 << 4 | rts | 1 << 3,
        _ => dtr | rts,
    };
    Ok(DCB {
        DCBlength: size_of::<DCB>() as u32,
        BaudRate: speed,
        _bitfield: BINARY_MODE | flow | if o.parity != 0 { 2 } else { 0 },
        ByteSize: o.data_bits,
        Parity: o.parity.min(4),
        StopBits: match o.stop_bits.trim() {
            "1" => ONESTOPBIT as u8,
            "1.5" => ONE5STOPBITS as u8,
            "2" => TWOSTOPBITS as u8,
            _ => anyhow::bail!("Stop bits must be 1, 1.5 or 2"),
        },
        XonChar: 17,
        XoffChar: 19,
        ..Default::default()
    })
}

pub type Emit<'a> = &'a mut (dyn FnMut(Output) -> Result<()> + Send);

/// Runs the command configured to start before the connection.
pub(crate) async fn prepare(p: &Profile, front: &Arc<dyn Front>) -> Result<()> {
    let line = p.options.pre_command.trim();
    if line.is_empty() || p.protocol == Protocol::Serial {
        return Ok(());
    }
    let line = line
        .replace("%host", &p.host)
        .replace("%port", &p.port.to_string());
    front.event(&format!("Running pre-connect command: {line}"));
    let out = net::command(&line)?
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("Could not run the pre-connect command")?;
    for text in [&out.stdout, &out.stderr] {
        for l in String::from_utf8_lossy(text).lines() {
            front.event(&format!("pre-connect command: {l}"));
        }
    }
    Ok(())
}

/// Runs a session to its end and returns the remote exit code, if there is one.
pub async fn run(
    mut p: Profile,
    front: Arc<dyn Front>,
    size: (u16, u16),
    mut input: UnboundedReceiver<Input>,
    emit: Emit<'_>,
) -> Result<Option<i32>> {
    p.validate()?;
    prepare(&p, &front).await?;
    if p.protocol == Protocol::Ssh {
        return ssh::run(p, front, size, input, emit).await;
    }
    let mut line = 0;
    let mut wire: Box<dyn Wire> = match p.protocol {
        Protocol::Telnet => Box::new(Telnet::new(&p, size)),
        Protocol::Supdup => Box::new(Supdup::new(&p.options, size)),
        Protocol::Serial => Box::new(SerialWire),
        Protocol::Rlogin => {
            if p.user.is_empty() {
                p.user = front.prompt("rlogin username: ", true).await?.trim().into();
            }
            Box::new(Rlogin::new(&p, size))
        }
        _ => Box::new(Raw),
    };
    let mut stream = if p.protocol == Protocol::Serial {
        let (stream, handle) = serial(&p)?;
        line = handle;
        front.event(&format!("Opened serial line {} at {} baud", p.host, p.port));
        stream
    } else {
        net::open(&p, &p.host, p.port as u16, &front).await?
    };
    stream.write_all(&wire.start()).await?;
    let mut mode = wire.mode();
    emit(Output::Mode {
        echo: mode.0,
        edit: mode.1,
    })?;
    emit(Output::Ready)?;
    if p.protocol == Protocol::Supdup {
        emit(Output::Data(b"\x1b%G".to_vec()))?;
    }
    let mut buf = vec![0; 32768];
    let period = Duration::from_secs(p.options.keepalive.clamp(1, 86400));
    let mut alive = tokio::time::interval_at(Instant::now() + period, period);
    let mut open = true;
    loop {
        tokio::select! {
            event = input.recv(), if open => {
                let mut taken = 0;
                let data = match event {
                    None => break,
                    Some(Input::Data(v)) => {
                        taken = v.len();
                        wire.send(v)
                    }
                    Some(Input::Size(w, h)) => wire.size(w, h),
                    Some(Input::Special(Special::Break)) if line != 0 => {
                        send_break(line).await;
                        continue;
                    }
                    Some(Input::Special(Special::Eof)) if p.protocol == Protocol::Raw => {
                        stream.shutdown().await?;
                        continue;
                    }
                    Some(Input::Special(s)) => wire.special(&s),
                    Some(Input::Options(o)) => {
                        p.options.keepalive = o.keepalive;
                        let period = Duration::from_secs(o.keepalive.clamp(1, 86400));
                        alive = tokio::time::interval_at(Instant::now() + period, period);
                        continue;
                    }
                };
                if !data.is_empty() {
                    front.raw(false, &data);
                    stream.write_all(&data).await?;
                }
                sent(taken);
            },
            _ = alive.tick(), if p.options.keepalive > 0 => {
                stream.write_all(&wire.keepalive()).await?;
            },
            read = stream.read(&mut buf) => {
                let n = read?;
                if n == 0 {
                    open = false;
                    break;
                }
                front.raw(true, &buf[..n]);
                let (text, reply) = wire.receive(&buf[..n]);
                if !reply.is_empty() {
                    front.raw(false, &reply);
                    stream.write_all(&reply).await?;
                }
                if wire.mode() != mode {
                    mode = wire.mode();
                    emit(Output::Mode { echo: mode.0, edit: mode.1 })?;
                }
                if !text.is_empty() {
                    emit(Output::Data(text))?;
                }
            }
        }
    }
    front.event("Connection closed");
    Ok((!open).then_some(0))
}
async fn send_break(handle: isize) {
    use windows_sys::Win32::Devices::Communication::*;
    unsafe { SetCommBreak(handle as _) };
    tokio::time::sleep(Duration::from_millis(250)).await;
    unsafe { ClearCommBreak(handle as _) };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telnet_negotiation() {
        let p = Profile {
            user: "ana".into(),
            ..Profile::default()
        };
        let mut t = Telnet::new(&p, (80, 255));
        assert_eq!(t.start()[..3], [IAC, WILL, NAWS]);
        assert_eq!(t.mode(), (true, true));
        // The server accepts window sizes and starts to echo, in pieces
        assert_eq!(t.receive(&[65, IAC, WILL]), (vec![65], vec![]));
        let (text, reply) = t.receive(&[ECHO, IAC, DO, NAWS, 66, IAC, IAC, 13, 0, 13, 10]);
        assert_eq!(text, [66, 255, 13, 13, 10]);
        assert_eq!(reply, [IAC, SB, NAWS, 0, 80, 0, 255, 255, IAC, SE]);
        assert_eq!(t.mode(), (false, true));
        // Unknown options are refused, unrequested known ones are accepted
        let (_, reply) = t.receive(&[IAC, WILL, 99, IAC, DO, 99, IAC, DO, BINARY]);
        assert_eq!(reply, [IAC, DONT, 99, IAC, WONT, 99, IAC, WILL, BINARY]);
        let (_, reply) = t.receive(&[IAC, SB, TTYPE, 1, IAC, SE]);
        assert_eq!(reply, b"\xff\xfa\x18\0XTERM-256COLOR\xff\xf0");
        let (_, reply) = t.receive(&[IAC, SB, NEW_ENVIRON, 1, IAC, SE]);
        assert_eq!(reply, b"\xff\xfa\x27\0\0USER\x01ana\xff\xf0");
        // A refused NEW-ENVIRON falls back to the old option
        let mut t = Telnet::new(&p, (80, 24));
        t.start();
        let (_, reply) = t.receive(&[IAC, DONT, NEW_ENVIRON]);
        assert_eq!(reply, [IAC, WILL, OLD_ENVIRON]);
        assert_eq!(t.send(vec![1, 255, 13]), [1, 255, 255, 13, 0]);
    }
    #[test]
    fn rlogin_and_supdup() {
        let mut p = Profile {
            user: "remote".into(),
            ..Profile::default()
        };
        p.options.local_user = "me".into();
        p.options.terminal = "xterm".into();
        let mut r = Rlogin::new(&p, (80, 24));
        assert_eq!(r.start(), b"\0me\0remote\0xterm/38400\0");
        assert!(r.size(100, 30).is_empty());
        let (text, reply) = r.receive(b"\0\x80hi");
        assert_eq!(text, b"hi");
        assert_eq!(reply, b"\xff\xffss\0\x1e\0\x64\0\0\0\0");

        let mut s = Supdup::new(&p.options, (80, 24));
        let hello = s.start();
        assert_eq!(hello.len(), 36);
        assert_eq!(hello[..6], [0o77, 0o77, 0o73, 0, 0, 0]);
        let (text, reply) = s.receive(b"Hello\x88A\x8f\x02\x03B\x90");
        assert_eq!(text, b"HelloA\x1b[3;4HB\x1b[2J\x1b[H");
        assert_eq!(reply, b"\xc0\xc2The Internet\0");
        assert_eq!(ITS.chars().count(), 32);
        assert_eq!(WAITS.chars().count(), 32);
    }
    #[test]
    fn serial_settings() -> Result<()> {
        let mut o = Options {
            data_bits: 7,
            stop_bits: "1.5".into(),
            parity: 3,
            flow: 2,
            ..Default::default()
        };
        let d = line_settings(115200, &o)?;
        assert_eq!(
            (d.BaudRate, d.ByteSize, d.Parity, d.StopBits),
            (115200, 7, 3, 1)
        );
        assert_eq!(d._bitfield & 4, 4);
        o.stop_bits = "3".into();
        assert!(line_settings(9600, &o).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn raw_loopback() -> Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let profile = Profile {
            protocol: Protocol::Raw,
            host: "127.0.0.1".into(),
            port: listener.local_addr()?.port().into(),
            ..Profile::default()
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(Input::Data(b"echo".to_vec()))?;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = [0; 4];
            socket.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"echo");
            socket.write_all(b"\x1b[32mOK").await.unwrap();
        });
        let mut screen = vt100::Parser::new(24, 80, 0);
        let mut emit = |ev| {
            if let Output::Data(v) = ev {
                screen.process(&v)
            }
            Ok(())
        };
        run(profile, Arc::new(Silent), (80, 24), rx, &mut emit).await?;
        server.await?;
        assert_eq!(screen.screen().contents(), "OK");
        Ok(())
    }
}
