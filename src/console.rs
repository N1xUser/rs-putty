use crate::{
    Options, Profile, Protocol,
    transport::{self, Input, Output},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::RefCell,
    fs::{File, OpenOptions},
    io::Write,
    ptr::{null, null_mut},
};
use tokio::sync::mpsc::Sender;
use windows_sys::Win32::{
    Foundation::*,
    System::Console::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use zeroize::Zeroizing;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn ask(s: &str) -> bool {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(s).as_ptr(),
            wide("rs-putty Security Alert").as_ptr(),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2 | MB_SETFOREGROUND,
        ) == IDYES
    }
}

fn ok(result: i32) -> Result<()> {
    if result == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn input() -> HANDLE {
    unsafe { GetStdHandle(STD_INPUT_HANDLE) }
}
fn output() -> HANDLE {
    unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }
}

fn dimensions() -> (u16, u16) {
    unsafe {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        if GetConsoleScreenBufferInfo(output(), &mut info) == 0 {
            return (120, 30);
        }
        let r = info.srWindow;
        (
            (r.Right - r.Left + 1).max(2) as u16,
            (r.Bottom - r.Top + 1).max(2) as u16,
        )
    }
}

fn write_text(s: &str) -> Result<()> {
    let text: Vec<u16> = s.encode_utf16().collect();
    let mut pos = 0;
    while pos < text.len() {
        let mut written = 0;
        let mut end = (pos + 16000).min(text.len());
        if (0xd800..=0xdbff).contains(&text[end - 1]) {
            end -= 1
        }
        unsafe {
            ok(WriteConsoleW(
                output(),
                text[pos..end].as_ptr(),
                (end - pos) as u32,
                &mut written,
                null(),
            ))?;
        }
        ensure!(written > 0, "Console closed");
        pos += written as usize;
    }
    Ok(())
}
fn prompt(label: &str, hide: bool) -> Result<Zeroizing<String>> {
    write_text(label)?;
    let mut buf = Zeroizing::new(vec![0u16; 4096]);
    let mut n = 0;
    unsafe {
        let mut mode = 0;
        ok(GetConsoleMode(input(), &mut mode))?;
        let settings = ENABLE_LINE_INPUT
            | ENABLE_PROCESSED_INPUT
            | ENABLE_EXTENDED_FLAGS
            | ENABLE_QUICK_EDIT_MODE
            | if hide { 0 } else { ENABLE_ECHO_INPUT };
        ok(SetConsoleMode(input(), settings))?;
        let res = ok(ReadConsoleW(
            input(),
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut n,
            null(),
        ));
        SetConsoleMode(input(), mode);
        res?;
    }
    if hide {
        write_text("\r\n")?
    }
    ensure!(n > 0, "Input closed");
    while n > 0 && matches!(buf[n as usize - 1], 10 | 13) {
        n -= 1;
    }
    Ok(Zeroizing::new(String::from_utf16(&buf[..n as usize])?))
}
#[derive(Default)]
struct Utf8Stream {
    tail: Vec<u8>,
}
impl Utf8Stream {
    fn decode(&mut self, bytes: &[u8]) -> String {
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
fn read_input(tx: Sender<Input>, p: &Profile, mut size: (u16, u16)) -> Result<()> {
    let mut keyboard = Keyboard::default();
    let mut buf = [INPUT_RECORD::default(); 256];
    let mut text = String::with_capacity(768);
    while !tx.is_closed() {
        let mut n = 0;
        unsafe {
            ok(ReadConsoleInputW(
                input(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut n,
            ))?;
        }
        text.clear();
        for event in &buf[..n as usize] {
            if event.EventType == WINDOW_BUFFER_SIZE_EVENT as u16 {
                let new = dimensions();
                if new != size {
                    size = new;
                    if tx.blocking_send(Input::Size(size.0, size.1)).is_err() {
                        return Ok(());
                    }
                }
            }
            if event.EventType != KEY_EVENT as u16 {
                continue;
            }
            let key = unsafe { event.Event.KeyEvent };
            if key.bKeyDown == 0 {
                continue;
            }
            let unit = unsafe { key.uChar.UnicodeChar };
            for _ in 0..key.wRepeatCount.max(1) {
                match (unit, key.wVirtualKeyCode) {
                    (0, VK_UP) => text.push_str("\x1b[A"),
                    (0, VK_DOWN) => text.push_str("\x1b[B"),
                    (0, VK_RIGHT) => text.push_str("\x1b[C"),
                    (0, VK_LEFT) => text.push_str("\x1b[D"),
                    (0, VK_DELETE) => text.push_str("\x1b[3~"),
                    (0, VK_HOME) => text.push_str("\x1b[H"),
                    (0, VK_END) => text.push_str("\x1b[F"),
                    (0, VK_PRIOR) => text.push_str("\x1b[5~"),
                    (0, VK_NEXT) => text.push_str("\x1b[6~"),
                    (0, VK_SPACE) => text.push('\0'),
                    (0, _) => {}
                    (8 | 127, VK_BACK) => {
                        text.push(if p.options.backspace { '\x08' } else { '\x7f' })
                    }
                    (13, _) if p.protocol == Protocol::Telnet && p.options.telnet_newline => {
                        text.push_str("\r\n")
                    }
                    _ => keyboard.push(unit, &mut text),
                }
            }
        }
        if !text.is_empty() {
            if p.options.echo == 1 {
                write_text(&text)?;
            }
            if tx
                .blocking_send(Input::Data(text.as_bytes().to_vec()))
                .is_err()
            {
                break;
            }
        }
    }
    Ok(())
}

fn open_log(opts: &Options) -> Result<Option<File>> {
    if !opts.log {
        return Ok(None);
    }
    let mut mode = OpenOptions::new();
    mode.write(true);
    if std::path::Path::new(&opts.logfile).exists() {
        match opts.log_mode {
            0 => {
                mode.truncate(true);
            }
            1 => {
                mode.append(true);
            }
            _ => {
                ensure!(
                    ask("Append to the existing session log?"),
                    "Logging cancelled."
                );
                mode.append(true);
            }
        }
    } else {
        mode.create_new(true);
    }
    let mut file = mode.open(&opts.logfile)?;
    if opts.header {
        writeln!(file, "rs-putty session  {:?}", std::time::SystemTime::now())?;
    }
    Ok(Some(file))
}
fn session(mut profile: Profile) -> Result<()> {
    if profile.protocol == Protocol::Ssh && profile.user.is_empty() {
        profile.user = if profile.options.system_user {
            std::env::var("USERNAME")?
        } else {
            prompt("login as: ", false)?.trim().to_string()
        };
    }
    profile.validate()?;
    let o = profile.options.clone();
    let title = if o.title.is_empty() {
        format!("{} - rs-putty", profile.host)
    } else {
        o.title.clone()
    };
    unsafe {
        ok(SetConsoleTitleW(wide(&title).as_ptr()))?;
    }
    let key = profile.key.clone();
    let label = format!("{}@{}'s password: ", profile.user, profile.host);
    let password = move || {
        if key.is_empty() {
            prompt(&label, true)
        } else if russh::keys::load_secret_key(&key, None).is_ok() {
            Ok(Zeroizing::default())
        } else {
            prompt("Passphrase for key: ", true)
        }
    };
    let mut logfile = open_log(&o)?;
    let mut stream = Utf8Stream::default();
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    let tx = RefCell::new(Some(tx));
    let size = dimensions();
    let keyboard_profile = profile.clone();
    let mut emit = |event| -> Result<()> {
        match event {
            Output::Ready => {
                unsafe {
                    ok(SetConsoleMode(
                        input(),
                        ENABLE_WINDOW_INPUT
                            | ENABLE_VIRTUAL_TERMINAL_INPUT
                            | ENABLE_EXTENDED_FLAGS
                            | ENABLE_QUICK_EDIT_MODE,
                    ))?;
                }
                let cursor = match o.cursor {
                    1 => 4,
                    2 => 6,
                    _ => 2,
                };
                write_text(&format!("\x1b[{} q", cursor - i32::from(o.blink)))?;
                if let Some(sender) = tx.borrow_mut().take() {
                    let keys = keyboard_profile.clone();
                    std::thread::Builder::new()
                        .name("console-input".into())
                        .spawn(move || {
                            let _ = read_input(sender, &keys, size);
                        })?;
                }
            }
            Output::Data(bytes) => {
                if let Some(file) = &mut logfile {
                    file.write_all(&bytes)?;
                    if o.flush {
                        file.flush()?;
                    }
                }
                let mut data = stream.decode(&bytes);
                if !o.bell {
                    data.retain(|c| c != '\x07');
                }
                if o.crlf {
                    data = data.replace('\n', "\r\n")
                }
                if o.lfcr {
                    data = data.replace('\r', "\r\n")
                }
                write_text(&data)?;
            }
        }
        Ok(())
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(transport::run(
            profile,
            password,
            size,
            rx,
            &mut emit,
            Box::new(ask),
        ))?;
    if !stream.tail.is_empty() {
        write_text("\u{fffd}")?;
    }
    Ok(())
}
fn output_mode(wrap: bool) -> u32 {
    ENABLE_VIRTUAL_TERMINAL_PROCESSING
        | ENABLE_PROCESSED_OUTPUT
        | DISABLE_NEWLINE_AUTO_RETURN
        | if wrap { ENABLE_WRAP_AT_EOL_OUTPUT } else { 0 }
}
fn run(profile: Profile) -> Result<()> {
    unsafe {
        SetConsoleCP(65001);
        SetConsoleOutputCP(65001);
        ok(SetConsoleMode(output(), output_mode(profile.options.wrap)))?;
    }
    let close = profile.options.close;
    let result = session(profile);
    if let Err(ref err) = result {
        let message = format!("{err:#}").replace(|c: char| c.is_control(), " ");
        let _ = write_text(&format!("\r\n\x1b[0;91m{message}\x1b[0m\r\n"));
    }
    if close == 1 || close == 2 && result.is_err() {
        let _ = write_text("\r\n\x1b[0mConnection closed. Close this window to exit.\r\n");
        loop {
            std::thread::park()
        }
    }
    Ok(())
}
fn pipe_name(token: &str) -> String {
    format!(r"\\.\pipe\rs-putty-{token}")
}
pub fn receive(token: &str) -> Result<()> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    ensure!(
        token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid session id"
    );
    let mut pipe = OpenOptions::new()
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
    let profile: Profile = serde_json::from_slice(&bytes)?;
    pipe.write_all(b"ok")?;
    drop(pipe);
    run(profile)
}
pub fn launch(profile: Profile) -> Result<()> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::windows::named_pipe::ServerOptions,
    };
    let helper = std::env::current_exe()?.with_file_name("rs-plink.exe");
    let wt = std::env::home_dir()
        .unwrap_or_default()
        .join("AppData/Local/Microsoft/WindowsApps/wt.exe");
    if wt.is_file() && helper.is_file() {
        let token = format!("{:032x}", rand::random::<u128>());
        let bytes = serde_json::to_vec(&profile)?;
        ensure!(bytes.len() <= 1_048_576, "Configuration too large");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        return rt.block_on(async {
            let mut pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name(&token))?;
            let child = std::process::Command::new(wt)
                .args([
                    "-w",
                    "new",
                    "--size",
                    "120,30",
                    "new-tab",
                    "--profile",
                    "{0caa0dad-35be-5f56-a8ff-afceeeaa6101}",
                    "--title",
                    "rs-putty",
                ])
                .arg(helper)
                .arg("--rs-session")
                .arg(&token)
                .spawn()?;
            drop(child);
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
        });
    }
    unsafe {
        ok(AllocConsole()).context("Unable to open the Windows console")?;
    }
    run(profile)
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
