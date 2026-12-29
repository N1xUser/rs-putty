//! Sessions inside a console: the questions of the tools, plink, and the window
//! that Windows Terminal can show instead of our own.
use crate::{
    Profile, Protocol,
    cmdline::Cmdline,
    ldisc::{Ldisc, Source},
    logging::{self, Log},
    transport::{self, Front, Input, Output, Special, Trust},
    wide, window,
};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Read, Write},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use windows_sys::Win32::{
    Foundation::*,
    System::Console::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use zeroize::Zeroizing;

fn ok(result: i32) -> Result<()> {
    if result == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
fn standard(which: STD_HANDLE) -> HANDLE {
    // SAFETY: plain query.
    unsafe { GetStdHandle(which) }
}
fn input() -> HANDLE {
    standard(STD_INPUT_HANDLE)
}
fn output() -> HANDLE {
    standard(STD_OUTPUT_HANDLE)
}
fn mode_of(h: HANDLE) -> Option<u32> {
    let mut mode = 0;
    // SAFETY: the handle may be of any kind; the call only fails for the others.
    unsafe { (GetConsoleMode(h, &mut mode) != 0).then_some(mode) }
}
fn dimensions() -> Option<(u16, u16)> {
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    [output(), standard(STD_ERROR_HANDLE)]
        .into_iter()
        // SAFETY: the structure is valid for the call.
        .find(|h| unsafe { GetConsoleScreenBufferInfo(*h, &mut info) } != 0)?;
    let r = info.srWindow;
    Some((
        (r.Right - r.Left + 1).max(2) as u16,
        (r.Bottom - r.Top + 1).max(2) as u16,
    ))
}

/// Joins characters whose bytes arrive in different pieces.
#[derive(Default)]
pub struct Utf8Stream {
    tail: Vec<u8>,
}
impl Utf8Stream {
    pub fn decode(&mut self, bytes: &[u8]) -> String {
        self.tail.extend_from_slice(bytes);
        let mut result = String::new();
        let mut offset = 0;
        while offset < self.tail.len() {
            match std::str::from_utf8(&self.tail[offset..]) {
                Ok(s) => {
                    result.push_str(s);
                    offset = self.tail.len();
                }
                Err(e) => {
                    let end = offset + e.valid_up_to();
                    result.push_str(std::str::from_utf8(&self.tail[offset..end]).unwrap());
                    offset = end;
                    if let Some(n) = e.error_len() {
                        result.push(char::REPLACEMENT_CHARACTER);
                        offset += n;
                    } else {
                        break;
                    }
                }
            }
        }
        self.tail.drain(..offset);
        result
    }
}
/// Removes what could take control of the terminal of the user.
pub fn sanitise(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .collect()
}
/// One of the output streams of the process.
pub struct Sink {
    handle: usize,
    console: bool,
    clean: bool,
    text: Utf8Stream,
}
impl Sink {
    pub fn new(which: STD_HANDLE, clean: Option<bool>, safe: bool) -> Self {
        let handle = standard(which);
        let console = mode_of(handle).is_some();
        Self {
            handle: handle as usize,
            console,
            clean: clean.unwrap_or(console && safe),
            text: Utf8Stream::default(),
        }
    }
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        if !self.console && !self.clean {
            return self.bytes(data);
        }
        let mut text = self.text.decode(data);
        if self.clean {
            text = sanitise(&text);
        }
        if !self.console {
            return self.bytes(text.as_bytes());
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut rest = &units[..];
        while !rest.is_empty() {
            let mut n = rest.len().min(16000);
            if n < rest.len() && (0xd800..0xdc00).contains(&rest[n - 1]) {
                n -= 1;
            }
            let mut written = 0;
            // SAFETY: the slice is valid for the given length.
            unsafe {
                ok(WriteConsoleW(
                    self.handle as HANDLE,
                    rest.as_ptr(),
                    n as u32,
                    &mut written,
                    null(),
                ))?;
            }
            ensure!(written > 0, "Console closed");
            rest = &rest[written as usize..];
        }
        Ok(())
    }
    fn bytes(&self, data: &[u8]) -> Result<()> {
        if self.handle == standard(STD_ERROR_HANDLE) as usize {
            std::io::stderr().write_all(data)?;
        } else {
            let mut out = std::io::stdout().lock();
            out.write_all(data)?;
            out.flush()?;
        }
        Ok(())
    }
}
/// Reads one line of the standard input, which may be a file.
pub fn read_line(echo: bool) -> Result<Zeroizing<String>> {
    let Some(mode) = mode_of(input()) else {
        let mut line = Zeroizing::new(vec![]);
        let mut byte = [0];
        while std::io::stdin().read(&mut byte)? == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        ensure!(!line.is_empty() || byte[0] == b'\n', "Input closed");
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        return Ok(Zeroizing::new(String::from_utf8_lossy(&line).into()));
    };
    let mut buf = Zeroizing::new(vec![0u16; 4096]);
    let mut n = 0;
    let settings = ENABLE_LINE_INPUT
        | ENABLE_PROCESSED_INPUT
        | ENABLE_EXTENDED_FLAGS
        | ENABLE_QUICK_EDIT_MODE
        | if echo { ENABLE_ECHO_INPUT } else { 0 };
    // SAFETY: the buffer is valid for the given length.
    let read = unsafe {
        SetConsoleMode(input(), settings);
        let read = ok(ReadConsoleW(
            input(),
            buf.as_mut_ptr().cast(),
            buf.len() as u32 - 1,
            &mut n,
            null(),
        ));
        SetConsoleMode(input(), mode);
        read
    };
    if !echo {
        eprintln!();
    }
    read?;
    ensure!(n > 0, transport::Cancelled);
    while n > 0 && matches!(buf[n as usize - 1], 10 | 13) {
        n -= 1;
    }
    Ok(Zeroizing::new(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Answers the questions of a session in the console.
pub struct Tty {
    pub batch: bool,
    pub verbose: bool,
    /// Asks about host keys in a message box.
    pub boxes: bool,
    /// Waits for Return after the login, so the server cannot imitate a question.
    pub antispoof: bool,
    pub clean: bool,
    pub log: Option<Arc<Log>>,
}
impl Tty {
    pub fn new(c: &Cmdline, log: Option<Arc<Log>>) -> Arc<dyn Front> {
        Arc::new(Self {
            batch: c.flag("-batch"),
            verbose: c.flag("-v"),
            boxes: false,
            antispoof: !c.flag("-no-antispoof"),
            clean: c.choice("sanitise-stderr") != Some(false),
            log,
        })
    }
    fn question(&self, text: &str) -> String {
        eprint!("{text}");
        read_line(true).map_or(String::new(), |s| s.trim().to_ascii_lowercase())
    }
    fn error(&self, text: &str) {
        let text = if self.clean {
            sanitise(text)
        } else {
            text.into()
        };
        eprint!("{text}");
    }
}
/// Opens the log of a tool and asks in the console about an existing file.
pub fn open_log(p: &Profile, batch: bool) -> Result<Option<Arc<Log>>> {
    Log::open(p, |name| {
        eprintln!("The session log file \"{name}\" already exists.");
        if batch {
            eprintln!("Logging will not be enabled.");
            return None;
        }
        eprint!(
            "Enter \"y\" to overwrite the file, \"n\" to append to it,\n\
             or just press Return to disable logging.\n\
             Wipe the log file? (y/n, Return cancels logging) "
        );
        match read_line(true).ok()?.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => Some(true),
            "n" | "no" => Some(false),
            _ => None,
        }
    })
}
fn message_box(text: &str, buttons: MESSAGEBOX_STYLE) -> i32 {
    // SAFETY: the strings live during the call.
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide("RS-Putty Security Alert").as_ptr(),
            MB_ICONWARNING | buttons | MB_SETFOREGROUND,
        )
    }
}
impl Front for Tty {
    fn ask(&self, label: &str, echo: bool) -> Result<Zeroizing<String>> {
        ensure!(
            !self.batch,
            "Cannot answer interactive prompts in batch mode"
        );
        self.error(label);
        read_line(echo)
    }
    fn host_key(&self, question: &str, _changed: bool) -> Trust {
        if self.boxes {
            let text = format!(
                "{question}\n\nYes: store the key and connect.\nNo: connect only this time.\n\
                 Cancel: abandon the connection."
            );
            return match message_box(&text, MB_YESNOCANCEL | MB_DEFBUTTON3) {
                IDYES => Trust::Save,
                IDNO => Trust::Once,
                _ => Trust::Reject,
            };
        }
        eprintln!("{question}");
        if self.batch {
            eprintln!("Connection abandoned.");
            return Trust::Reject;
        }
        match self
            .question("Store key in cache? (y/n, Return cancels connection) ")
            .as_str()
        {
            "y" | "yes" => Trust::Save,
            "n" | "no" => Trust::Once,
            _ => {
                eprintln!("Connection abandoned.");
                Trust::Reject
            }
        }
    }
    fn confirm(&self, question: &str) -> bool {
        if self.boxes {
            return message_box(question, MB_YESNO | MB_DEFBUTTON2) == IDYES;
        }
        eprintln!("{question}");
        if !self.batch
            && matches!(
                self.question("Continue with connection? (y/n) ").as_str(),
                "y" | "yes"
            )
        {
            return true;
        }
        eprintln!("Connection abandoned.");
        false
    }
    fn show(&self, text: &str) {
        self.error(text);
    }
    fn event(&self, text: &str) {
        if self.verbose {
            self.error(&format!("{text}\r\n"));
        }
        if let Some(log) = &self.log {
            log.event(text);
        }
    }
    fn logged_in(&self) {
        let interactive = mode_of(input()).is_some() && mode_of(output()).is_some();
        if self.antispoof && !self.batch && !self.boxes && interactive {
            self.question("Access granted. Press Return to begin session. ");
        }
    }
    fn raw(&self, incoming: bool, data: &[u8]) {
        if let Some(log) = &self.log {
            log.raw(incoming, data);
        }
    }
    fn wants_raw(&self) -> bool {
        self.log.as_ref().is_some_and(|l| l.kind() == logging::RAW)
    }
}

/// Restores the console when the program ends.
struct Restore([(usize, Option<u32>); 2]);
impl Restore {
    fn new() -> Self {
        Self([input(), output()].map(|h| (h as usize, mode_of(h))))
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        for (h, mode) in self.0 {
            if let Some(mode) = mode {
                // SAFETY: the standard handles stay open until the end.
                unsafe { SetConsoleMode(h as HANDLE, mode) };
            }
        }
    }
}
/// Tells the session about changes in the size of the console.
fn watch_size(tx: UnboundedSender<Input>, mut size: (u16, u16)) {
    std::thread::spawn(move || {
        while !tx.is_closed() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if let Some(new) = dimensions().filter(|new| *new != size) {
                size = new;
                let _ = tx.send(Input::Size(size.0, size.1));
            }
        }
    });
}
/// Sends the standard input to the session until it ends.
fn feed_input(tx: UnboundedSender<Input>) {
    if mode_of(input()).is_none() {
        let mut buf = vec![0; 32768];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut buf) {
            if !transport::send_block(&tx, &buf[..n]) {
                return;
            }
        }
        let _ = tx.send(Input::Special(Special::Eof));
        return;
    }
    let mut buf = [0u16; 1024];
    let mut lead = None;
    loop {
        let mut n = 0;
        // SAFETY: the buffer is valid for the given length.
        let read =
            unsafe { ReadConsoleW(input(), buf.as_mut_ptr().cast(), 1024, &mut n, null()) != 0 };
        if !read || n == 0 {
            break;
        }
        let mut units: Vec<u16> = lead.take().into_iter().collect();
        units.extend(&buf[..n as usize]);
        if units.last().is_some_and(|u| (0xd800..0xdc00).contains(u)) {
            lead = units.pop();
        }
        let line = mode_of(input()).is_some_and(|m| m & ENABLE_LINE_INPUT != 0);
        if line && units[0] == 26 {
            break;
        }
        let text = String::from_utf16_lossy(&units);
        if tx.send(Input::Data(text.into_bytes())).is_err() {
            return;
        }
    }
    let _ = tx.send(Input::Special(Special::Eof));
}

/// Runs plink: one session between the network and the standard streams.
pub async fn plink(p: Profile, c: &Cmdline) -> Result<i32> {
    let log = open_log(&p, c.flag("-batch"))?;
    let front = Tty::new(c, log.clone());
    let restore = Restore::new();
    let size = dimensions().unwrap_or((80, 24));
    let safe = p.options.no_pty;
    let mut out = Sink::new(STD_OUTPUT_HANDLE, c.choice("sanitise-stdout"), safe);
    let mut err = Sink::new(STD_ERROR_HANDLE, c.choice("sanitise-stderr"), safe);
    let ssh = p.protocol == Protocol::Ssh;
    let status_expected = ssh && p.connect_to.is_empty() && !p.options.no_shell;
    let (tx, rx) = unbounded_channel();
    // The session goes on after the end of the input, so this copy stays
    let _open = tx.clone();
    let mut sender = Some(tx);
    let mut emit = |event| -> Result<()> {
        match event {
            Output::Mode { echo, edit } => {
                if mode_of(input()).is_some() {
                    let mut mode = ENABLE_PROCESSED_INPUT | ENABLE_EXTENDED_FLAGS;
                    if edit {
                        mode |= ENABLE_LINE_INPUT | ENABLE_QUICK_EDIT_MODE;
                        // Windows only echoes whole lines
                        if echo {
                            mode |= ENABLE_ECHO_INPUT;
                        }
                    } else {
                        mode |= ENABLE_VIRTUAL_TERMINAL_INPUT;
                    }
                    // SAFETY: the handle is a console.
                    unsafe { SetConsoleMode(input(), mode) };
                }
                if let Some(mode) = mode_of(output()) {
                    let mode = mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING | ENABLE_PROCESSED_OUTPUT;
                    // SAFETY: as above.
                    unsafe { SetConsoleMode(output(), mode) };
                }
            }
            Output::Ready => {
                if let Some(tx) = sender.take() {
                    if mode_of(output()).is_some() {
                        watch_size(tx.clone(), size);
                    }
                    std::thread::spawn(move || feed_input(tx));
                }
            }
            Output::Data(data) => {
                if let Some(log) = &log {
                    log.output(&data);
                    if log.kind() == logging::PRINTABLE {
                        log.printable(&sanitise(&String::from_utf8_lossy(&data)));
                    }
                }
                out.write(&data)?;
            }
            Output::Error(data) => err.write(&data)?,
        }
        Ok(())
    };
    let status = transport::run(p, front, size, rx, &mut emit).await;
    drop(restore);
    match status? {
        Some(code) => Ok(code),
        None if status_expected => {
            eprintln!("Remote process exit code unavailable");
            Ok(1)
        }
        None => Ok(0),
    }
}

// ------------------------------------------------------------- Windows Terminal
#[derive(Default)]
struct Keyboard {
    lead: Option<u16>,
}
impl Keyboard {
    fn push(&mut self, u: u16, out: &mut String) {
        if let Some(lead) = self.lead.take() {
            if (0xdc00..=0xdfff).contains(&u) {
                let code = 0x10000 + ((lead as u32 - 0xd800) << 10) + (u as u32 - 0xdc00);
                out.push(char::from_u32(code).unwrap());
                return;
            }
            out.push(char::REPLACEMENT_CHARACTER);
        }
        if (0xd800..=0xdbff).contains(&u) {
            self.lead = Some(u)
        } else {
            out.push(char::from_u32(u.into()).unwrap_or(char::REPLACEMENT_CHARACTER))
        }
    }
}
type Discipline = Arc<Mutex<(Ldisc, Sink)>>;
fn read_keys(tx: UnboundedSender<Input>, p: &Profile, ldisc: Discipline) -> Result<()> {
    let mut keyboard = Keyboard::default();
    let mut buf = [INPUT_RECORD::default(); 256];
    let mut size = dimensions();
    while !tx.is_closed() {
        let mut n = 0;
        // SAFETY: the buffer is valid for the given length.
        unsafe { ok(ReadConsoleInputW(input(), buf.as_mut_ptr(), 256, &mut n))? };
        let mut parts: Vec<(String, Source)> = vec![];
        let mut push = |text: &str, source: Source| match parts.last_mut() {
            Some((last, s)) if *s == source => last.push_str(text),
            _ => parts.push((text.into(), source)),
        };
        for event in &buf[..n as usize] {
            if event.EventType == WINDOW_BUFFER_SIZE_EVENT as u16 {
                let new = dimensions();
                if new != size
                    && let Some((w, h)) = new
                {
                    size = new;
                    let _ = tx.send(Input::Size(w, h));
                }
            }
            if event.EventType != KEY_EVENT as u16 {
                continue;
            }
            // SAFETY: the event type says which member is valid.
            let (key, unit) = unsafe {
                let key = event.Event.KeyEvent;
                (key, key.uChar.UnicodeChar)
            };
            if key.bKeyDown == 0 {
                continue;
            }
            for _ in 0..key.wRepeatCount.max(1) {
                let code = match (unit, key.wVirtualKeyCode) {
                    (0, VK_UP) => "\x1b[A",
                    (0, VK_DOWN) => "\x1b[B",
                    (0, VK_RIGHT) => "\x1b[C",
                    (0, VK_LEFT) => "\x1b[D",
                    (0, VK_DELETE) => "\x1b[3~",
                    (0, VK_HOME) => "\x1b[H",
                    (0, VK_END) => "\x1b[F",
                    (0, VK_PRIOR) => "\x1b[5~",
                    (0, VK_NEXT) => "\x1b[6~",
                    (0, VK_SPACE) => "\0",
                    (0, _) => "",
                    (8 | 127, VK_BACK) => {
                        let code = if p.options.backspace { "\x08" } else { "\x7f" };
                        push(code, Source::Key);
                        ""
                    }
                    (13, _) => {
                        push("\r", Source::Key);
                        ""
                    }
                    _ => {
                        let mut text = String::new();
                        keyboard.push(unit, &mut text);
                        push(&text, Source::Typed);
                        ""
                    }
                };
                if !code.is_empty() {
                    push(code, Source::Typed);
                }
            }
        }
        for (text, source) in parts {
            let mut ldisc = ldisc.lock().unwrap();
            let out = ldisc.0.send(text.as_bytes(), source);
            ldisc.1.write(&out.echo)?;
            for item in out.send {
                if tx.send(item).is_err() {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}
fn session(p: Profile) -> Result<()> {
    let o = p.options.clone();
    // SAFETY: the string lives during the call.
    unsafe { SetConsoleTitleW(wide(&p.window_title()).as_ptr()) };
    let log = Log::open(&p, |name| logging::ask_existing(null_mut(), name))?;
    let front: Arc<dyn Front> = Arc::new(Tty {
        batch: false,
        verbose: false,
        boxes: true,
        antispoof: false,
        clean: true,
        log: log.clone(),
    });
    let ldisc: Discipline = Arc::new(Mutex::new((
        Ldisc::new(p.protocol, &o),
        Sink::new(STD_OUTPUT_HANDLE, Some(false), false),
    )));
    let size = dimensions().unwrap_or((120, 30));
    let (tx, rx) = unbounded_channel();
    let mut sender = Some(tx.clone());
    let keys = p.clone();
    let mut emit = |event| -> Result<()> {
        match event {
            Output::Ready => {
                // SAFETY: the handle is the console of this window.
                unsafe {
                    ok(SetConsoleMode(
                        input(),
                        ENABLE_WINDOW_INPUT
                            | ENABLE_VIRTUAL_TERMINAL_INPUT
                            | ENABLE_EXTENDED_FLAGS
                            | ENABLE_QUICK_EDIT_MODE,
                    ))?;
                }
                let cursor = [2, 4, 6][o.cursor.min(2) as usize] - i32::from(o.blink);
                let text = format!("\x1b[{cursor} q");
                ldisc.lock().unwrap().1.write(text.as_bytes())?;
                if let Some(tx) = sender.take() {
                    let (keys, ldisc) = (keys.clone(), ldisc.clone());
                    std::thread::spawn(move || read_keys(tx, &keys, ldisc));
                }
            }
            Output::Mode { echo, edit } => {
                let mut ldisc = ldisc.lock().unwrap();
                for item in ldisc.0.mode(echo, edit).send {
                    let _ = tx.send(item);
                }
            }
            Output::Data(bytes) | Output::Error(bytes) => {
                if let Some(log) = &log {
                    log.output(&bytes);
                    if log.kind() == logging::PRINTABLE {
                        log.printable(&sanitise(&String::from_utf8_lossy(&bytes)));
                    }
                }
                let mut data = bytes;
                if o.bell == 0 {
                    data.retain(|b| *b != 7);
                }
                let replace = |data: Vec<u8>, from: u8| -> Vec<u8> {
                    data.into_iter()
                        .flat_map(|b| if b == from { vec![13, 10] } else { vec![b] })
                        .collect()
                };
                if o.crlf {
                    data = replace(data, 10);
                }
                if o.lfcr {
                    data = replace(data, 13);
                }
                ldisc.lock().unwrap().1.write(&data)?;
            }
        }
        Ok(())
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(transport::run(p, front, size, rx, &mut emit))?;
    Ok(())
}
fn output_mode(wrap: bool) -> u32 {
    ENABLE_VIRTUAL_TERMINAL_PROCESSING
        | ENABLE_PROCESSED_OUTPUT
        | DISABLE_NEWLINE_AUTO_RETURN
        | if wrap { ENABLE_WRAP_AT_EOL_OUTPUT } else { 0 }
}
fn run(mut profile: Profile) -> Result<()> {
    // SAFETY: the handles are the console of this window.
    unsafe {
        SetConsoleCP(65001);
        SetConsoleOutputCP(65001);
        ok(SetConsoleMode(output(), output_mode(profile.options.wrap)))?;
    }
    profile.split_host();
    let close = profile.options.close;
    let result = session(profile);
    let mut out = Sink::new(STD_OUTPUT_HANDLE, Some(false), false);
    if let Err(err) = &result {
        let message = sanitise(&format!("{err:#}")).replace(['\r', '\n'], " ");
        let _ = out.write(format!("\r\n\x1b[0;91m{message}\x1b[0m\r\n").as_bytes());
    }
    if close == 1 || close == 2 && result.is_err() {
        let _ = out.write(b"\r\n\x1b[0mConnection closed. Close this window to exit.\r\n");
        loop {
            std::thread::park()
        }
    }
    Ok(())
}
fn pipe_name(token: &str) -> String {
    format!(r"\\.\pipe\rs-putty-{token}")
}
/// Takes the session that rs-putty handed over and runs it in this console.
pub fn receive(token: &str) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    ensure!(
        token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid session id"
    );
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(0x10000)
        .open(pipe_name(token))?;
    let mut length = [0u8; 4];
    pipe.read_exact(&mut length)?;
    let size = u32::from_le_bytes(length) as usize;
    ensure!(size <= 1_048_576, "Configuration too large");
    let mut bytes = vec![0; size];
    pipe.read_exact(&mut bytes)?;
    let profile = window::unpack(&bytes)?;
    pipe.write_all(b"ok")?;
    drop(pipe);
    run(profile)
}
/// Opens the session in Windows Terminal. Fails when it is not installed.
pub fn launch(p: &Profile, connect_to: &str) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let helper = std::env::current_exe()?.with_file_name("rs-plink.exe");
    ensure!(
        helper.is_file(),
        "rs-plink.exe must be next to rs-putty.exe"
    );
    let wt = std::env::home_dir()
        .unwrap_or_default()
        .join("AppData/Local/Microsoft/WindowsApps/wt.exe");
    ensure!(wt.is_file(), "Windows Terminal is not installed");
    let token = format!("{:032x}", rand::random::<u128>());
    let bytes = window::pack(p, connect_to)?;
    ensure!(bytes.len() <= 1_048_576, "Configuration too large");
    let (cols, rows) = (p.options.cols, p.options.rows);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut pipe = crate::pipe::server(&pipe_name(&token), true)?;
        std::process::Command::new(wt)
            .args(["-w", "new", "--size", &format!("{cols},{rows}"), "new-tab"])
            .args(["--profile", "{0caa0dad-35be-5f56-a8ff-afceeeaa6101}"])
            .args(["--title", "RS-Putty"])
            .arg(helper)
            .arg("--rs-session")
            .arg(&token)
            .spawn()?;
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            pipe.connect().await?;
            pipe.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
            pipe.write_all(&bytes).await?;
            let mut ack = [0; 2];
            pipe.read_exact(&mut ack).await?;
            ensure!(&ack == b"ok", "Could not start session");
            Ok(())
        })
        .await
        .context("Windows Terminal did not start the session")?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_codepoints() {
        let text = "Español e\u{301} 世界 العربية \u{1f469}\u{200d}\u{1f4bb} \u{1f1e8}\u{1f1f1} \u{1f44d}\u{1f3fd}";
        let mut decoder = Utf8Stream::default();
        let mut keyboard = Keyboard::default();
        let mut typed = String::new();
        for unit in text.encode_utf16() {
            keyboard.push(unit, &mut typed)
        }
        assert_eq!(typed, text);
        let received = text
            .as_bytes()
            .iter()
            .map(|b| decoder.decode(&[*b]))
            .collect::<String>();
        assert_eq!(received, text);
        assert!(decoder.tail.is_empty());
    }
    #[test]
    fn malformed_input_preserves_next_text() {
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.decode(b"ab\xffcd\xe3"), "ab\u{fffd}cd");
        assert_eq!(stream.decode(b"ef"), "\u{fffd}ef");
        assert_eq!(sanitise("a\x1b[31mb\u{9b}\r\n\tñ"), "a[31mb\r\n\tñ");
    }
    #[test]
    fn line_feed_keeps_column() {
        let cursor = |wrap, text: &str| unsafe {
            AllocConsole();
            let screen = CreateConsoleScreenBuffer(
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                CONSOLE_TEXTMODE_BUFFER,
                null(),
            );
            assert_ne!(screen, INVALID_HANDLE_VALUE);
            ok(SetConsoleMode(screen, output_mode(wrap))).unwrap();
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut written = 0;
            ok(WriteConsoleW(
                screen,
                text.as_ptr(),
                text.len() as u32,
                &mut written,
                null(),
            ))
            .unwrap();
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            ok(GetConsoleScreenBufferInfo(screen, &mut info)).unwrap();
            CloseHandle(screen);
            (info.dwCursorPosition.X, info.dwCursorPosition.Y)
        };
        for wrap in [true, false] {
            assert_eq!(cursor(wrap, "abc\ndef"), (6, 1));
            assert_eq!(cursor(wrap, "abc\r\ndef"), (3, 1));
        }
    }
}
