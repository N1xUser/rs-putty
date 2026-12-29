//! The terminal window of a session.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    Profile, Protocol, config_dir, dialog, from_wide, keys,
    ldisc::{Ldisc, Source},
    load_sessions,
    logging::{self, Log},
    render::{self, Bar, Canvas, Frame, Glyph, Look, Mark, Row, Underline},
    terminal::{self, Action, Button, Cell as Char, Edit, Mods, Pos, Press, Role, Size, Terminal},
    theme,
    transport::{self, Front, Input, Output, Special, Trust},
    wide,
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    io::{Read, Write},
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel, sync_channel},
    },
    time::Instant,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    Media::Audio::*,
    System::{
        DataExchange::*, Diagnostics::Debug::*, LibraryLoader::GetModuleHandleW, Memory::*,
        Threading::GetCurrentThreadId,
    },
    UI::{
        Controls::{MARGINS, WM_MOUSELEAVE},
        HiDpi::*,
        Input::{Ime::*, KeyboardAndMouse::*},
        Shell::ShellExecuteW,
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

const WM_NET: u32 = WM_APP + 1;
const WM_SETTINGS: u32 = WM_APP + 2;
/// The settings window closed without changes.
const WM_UNCHANGED: u32 = WM_APP + 3;

const TIMER_CURSOR: usize = 1;
const TIMER_TEXT: usize = 2;
const TIMER_BELL: usize = 3;
const TIMER_RESTART: usize = 4;
const TIMER_BUSY: usize = 5;

// Commands of the menus. Windows keeps the lowest four bits of these numbers.
const LOG: usize = 0x0010;
const NEW: usize = 0x0020;
const DUPLICATE: usize = 0x0030;
const RESTART: usize = 0x0040;
const SETTINGS: usize = 0x0050;
const COPY_ALL: usize = 0x0060;
const CLEAR: usize = 0x0070;
const RESET: usize = 0x0080;
const FULL_SCREEN: usize = 0x0090;
const HELP: usize = 0x00a0;
const ABOUT: usize = 0x00b0;
const COPY: usize = 0x00c0;
const PASTE: usize = 0x00d0;
const SPECIAL: usize = 0x0400;
const SAVED: usize = 0x1000;
const SAVED_END: usize = 0xe000;

/// Messages from the session to the window.
enum Net {
    Out(Output),
    Show(String),
    Event(String),
    Ask(String, bool, Sender<Option<Zeroizing<String>>>),
    HostKey(String, Sender<Trust>),
    Confirm(String, Sender<bool>),
    Closed(Result<Option<i32>, anyhow::Error>),
}
struct Gui {
    h: isize,
    to: SyncSender<Net>,
    posted: Arc<AtomicBool>,
    log: Option<Arc<Log>>,
}
impl Gui {
    fn send(&self, message: Net) -> Result<()> {
        self.to
            .send(message)
            .ok()
            .context("The window was closed")?;
        if !self.posted.swap(true, SeqCst) {
            unsafe { PostMessageW(self.h as HWND, WM_NET, 0, 0) };
        }
        Ok(())
    }
}
impl Front for Gui {
    fn ask(&self, label: &str, echo: bool) -> Result<Zeroizing<String>> {
        let (tx, rx) = channel();
        self.send(Net::Ask(label.into(), echo, tx))?;
        rx.recv()
            .ok()
            .flatten()
            .ok_or_else(|| anyhow::Error::new(transport::Cancelled))
    }
    fn host_key(&self, question: &str, _: bool) -> Trust {
        let (tx, rx) = channel();
        if self.send(Net::HostKey(question.into(), tx)).is_err() {
            return Trust::Reject;
        }
        rx.recv().unwrap_or(Trust::Reject)
    }
    fn confirm(&self, question: &str) -> bool {
        let (tx, rx) = channel();
        self.send(Net::Confirm(question.into(), tx)).is_ok() && rx.recv().unwrap_or(false)
    }
    fn show(&self, text: &str) {
        let _ = self.send(Net::Show(text.into()));
    }
    fn event(&self, text: &str) {
        if let Some(log) = &self.log {
            log.event(text);
        }
        let _ = self.send(Net::Event(text.into()));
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
struct Session {
    to: UnboundedSender<Input>,
    from: Receiver<Net>,
    posted: Arc<AtomicBool>,
    log: Option<Arc<Log>>,
}
/// A question that is being answered in the terminal.
struct Prompt {
    echo: bool,
    text: Zeroizing<String>,
    reply: Sender<Option<Zeroizing<String>>>,
}

struct Window {
    h: Cell<HWND>,
    profile: RefCell<Profile>,
    connect_to: String,
    term: RefCell<Terminal>,
    ldisc: RefCell<Ldisc>,
    canvas: RefCell<Canvas>,
    session: RefCell<Option<Session>>,
    prompt: RefCell<Option<Prompt>>,
    ready: Cell<bool>,
    /// Typing that arrived before the session could take it.
    pending: RefCell<Vec<Input>>,
    events: RefCell<Vec<String>>,
    event_window: Cell<HWND>,
    printer: RefCell<Vec<u8>>,
    /// Text of the last selection, for the paste actions that do not use the clipboard.
    copied: RefCell<String>,
    own_clipboard: Cell<bool>,
    title: RefCell<String>,
    icon: RefCell<String>,
    dpi: Cell<i32>,
    offset: Cell<(i32, i32)>,
    focus: Cell<bool>,
    blink: Cell<bool>,
    text_hidden: Cell<bool>,
    flash: Cell<bool>,
    flashing: Cell<bool>,
    full: Cell<Option<(isize, WINDOWPLACEMENT)>>,
    sizing: Cell<bool>,
    tip: Cell<HWND>,
    sent_size: Cell<(u16, u16)>,
    pointer_hidden: Cell<bool>,
    last_move: Cell<isize>,
    last_click: Cell<(Button, i32, Press)>,
    wheel: Cell<i32>,
    lead: Cell<u16>,
    compose: Cell<u8>,
    compose_first: Cell<char>,
    compose_key: Cell<u16>,
    alt_number: Cell<u32>,
    popup: Cell<HMENU>,
    saved: RefCell<Vec<String>>,
    saved_menu: Cell<HMENU>,
    specials: RefCell<Vec<Special>>,
    settings_open: Cell<bool>,
    painted: Cell<Instant>,
    /// The mouse is over the scrollbar, or holds it at this distance from its top.
    bar_hot: Cell<bool>,
    bar_held: Cell<Option<f32>>,
    /// Link under the mouse.
    hover: RefCell<Option<(Pos, Pos, String)>>,
    hover_at: Cell<Pos>,
    link_click: Cell<bool>,
    /// Points added to the size of the font with the mouse wheel.
    zoom: Cell<i32>,
    frame_colour: Cell<Option<[u8; 3]>>,
    broken: Cell<bool>,
}
thread_local! {
    static WINDOW: Cell<Option<&'static Window>> = const { Cell::new(None) };
}

fn low(l: isize) -> i32 {
    i32::from(l as i16)
}
fn high(l: isize) -> i32 {
    i32::from((l >> 16) as i16)
}
fn colour([r, g, b]: [u8; 3]) -> u32 {
    u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16
}
unsafe fn attribute(h: HWND, name: DWMWINDOWATTRIBUTE, value: u32) {
    // Older versions of Windows ignore the ones that they do not know
    DwmSetWindowAttribute(h, name as u32, &value as *const _ as *const _, 4);
}
/// What to do with a key.
enum Key {
    /// Windows gives it its normal meaning.
    System,
    Nothing,
    Bytes(Vec<u8>, Source),
}

impl Window {
    fn new(p: Profile) -> Result<Self> {
        let o = &p.options;
        let (cols, rows) = (o.cols.max(1), o.rows.max(1));
        Ok(Self {
            h: Cell::new(null_mut()),
            connect_to: p.connect_to.clone(),
            term: RefCell::new(Terminal::new(o, cols, rows)),
            ldisc: RefCell::new(Ldisc::new(p.protocol, o)),
            canvas: RefCell::new(Canvas::new()?),
            session: RefCell::new(None),
            prompt: RefCell::new(None),
            ready: Cell::new(false),
            pending: RefCell::new(vec![]),
            events: RefCell::new(vec![]),
            event_window: Cell::new(null_mut()),
            printer: RefCell::new(vec![]),
            copied: RefCell::new(String::new()),
            own_clipboard: Cell::new(false),
            title: RefCell::new(p.window_title()),
            icon: RefCell::new(p.window_title()),
            dpi: Cell::new(96),
            offset: Cell::new((1, 1)),
            focus: Cell::new(false),
            blink: Cell::new(true),
            text_hidden: Cell::new(false),
            flash: Cell::new(false),
            flashing: Cell::new(false),
            full: Cell::new(None),
            sizing: Cell::new(false),
            tip: Cell::new(null_mut()),
            sent_size: Cell::new((cols, rows)),
            pointer_hidden: Cell::new(false),
            last_move: Cell::new(-1),
            last_click: Cell::new((Button::None, 0, Press::Release)),
            wheel: Cell::new(0),
            lead: Cell::new(0),
            compose: Cell::new(0),
            compose_first: Cell::new(' '),
            compose_key: Cell::new(0),
            alt_number: Cell::new(0),
            popup: Cell::new(null_mut()),
            saved: RefCell::new(vec![]),
            saved_menu: Cell::new(null_mut()),
            specials: RefCell::new(vec![]),
            settings_open: Cell::new(false),
            painted: Cell::new(Instant::now()),
            bar_hot: Cell::new(false),
            bar_held: Cell::new(None),
            hover: RefCell::new(None),
            hover_at: Cell::new(Pos { y: 0, x: -1 }),
            link_click: Cell::new(false),
            zoom: Cell::new(0),
            frame_colour: Cell::new(None),
            broken: Cell::new(false),
            profile: RefCell::new(p),
        })
    }

    // ------------------------------------------------------------- session
    fn start(&self) {
        let mut p = self.profile.borrow().clone();
        p.connect_to = self.connect_to.clone();
        p.split_host();
        let h = self.h.get();
        let log = Log::open(&p, |name| logging::ask_existing(h, name)).unwrap_or_else(|e| {
            dialog::notify(h, "RS-Putty Error", &format!("{e:#}"), true);
            None
        });
        let mut term = self.term.borrow_mut();
        term.log = log
            .as_ref()
            .filter(|l| l.kind() == logging::PRINTABLE)
            .map(|_| String::new());
        let size = (term.cols as u16, term.rows as u16);
        drop(term);
        self.sent_size.set(size);
        self.ready.set(false);
        let (to, input) = unbounded_channel();
        let (tx, from) = sync_channel(256);
        let posted = Arc::new(AtomicBool::new(false));
        let gui = Arc::new(Gui {
            h: h as isize,
            to: tx,
            posted: posted.clone(),
            log: log.clone(),
        });
        *self.session.borrow_mut() = Some(Session {
            to,
            from,
            posted,
            log,
        });
        self.event(&match p.protocol {
            Protocol::Serial => format!("Opening serial line {}", p.host),
            _ => format!("Connecting to {} port {}", p.host, p.port),
        });
        let spawned = std::thread::Builder::new()
            .name("session".into())
            .spawn(move || {
                let front: Arc<dyn Front> = gui.clone();
                let mut emit = |out| gui.send(Net::Out(out));
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| {
                        let result = rt.block_on(transport::run(p, front, size, input, &mut emit));
                        rt.shutdown_background();
                        result
                    });
                let _ = gui.send(Net::Closed(result));
            });
        if let Err(e) = spawned {
            dialog::notify(h, "RS-Putty Fatal Error", &e.to_string(), true);
        }
        unsafe { self.menus() };
    }
    fn event(&self, text: &str) {
        let line = format!("{}\t{text}", logging::stamp());
        let h = self.event_window.get();
        if unsafe { IsWindow(h) } != 0 {
            dialog::add(h, EVENT_LIST, LB_ADDSTRING, &line);
        }
        self.events.borrow_mut().push(line);
    }
    fn active(&self) -> bool {
        self.session.borrow().is_some()
    }
    fn network(&self) {
        if let Some(s) = &*self.session.borrow() {
            s.posted.store(false, SeqCst);
        }
        let started = Instant::now();
        loop {
            let next = match &*self.session.borrow() {
                Some(s) => s.from.try_recv(),
                None => return,
            };
            match next {
                Ok(message) => self.receive(message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
            // Leave time for the keyboard and for painting
            if started.elapsed().as_millis() > 15 {
                unsafe {
                    PostMessageW(self.h.get(), WM_NET, 0, 0);
                    if self.painted.get().elapsed().as_millis() > 40 {
                        UpdateWindow(self.h.get());
                    }
                }
                break;
            }
        }
    }
    fn receive(&self, message: Net) {
        let h = self.h.get();
        match message {
            Net::Out(Output::Data(data)) | Net::Out(Output::Error(data)) => {
                if let Some(Session { log: Some(log), .. }) = &*self.session.borrow() {
                    log.output(&data);
                }
                self.feed(&data);
            }
            Net::Out(Output::Ready) => {
                self.ready.set(true);
                let waiting = std::mem::take(&mut *self.pending.borrow_mut());
                for item in waiting {
                    self.send(item);
                }
            }
            Net::Out(Output::Mode { echo, edit }) => {
                let out = self.ldisc.borrow_mut().mode(echo, edit);
                self.output(out);
            }
            Net::Show(text) => {
                let bytes = self.term.borrow().encode(&text);
                self.feed(&bytes);
            }
            Net::Event(text) => self.event(&text),
            Net::Ask(label, echo, reply) => {
                // Text typed in advance answers the question
                let bytes = self.term.borrow().encode(&label.replace('\n', "\r\n"));
                self.feed(&bytes);
                *self.prompt.borrow_mut() = Some(Prompt {
                    echo,
                    text: Zeroizing::default(),
                    reply,
                });
            }
            Net::HostKey(question, reply) => {
                let _ = reply.send(dialog::host_key(h, &question));
            }
            Net::Confirm(question, reply) => {
                let _ = reply.send(dialog::confirm(h, "RS-Putty Security Alert", &question));
            }
            Net::Closed(result) => self.closed(result),
        }
    }
    fn closed(&self, result: Result<Option<i32>>) {
        *self.session.borrow_mut() = None;
        *self.prompt.borrow_mut() = None;
        self.ready.set(false);
        self.pending.borrow_mut().clear();
        let close = self.profile.borrow().options.close;
        let h = self.h.get();
        let cancelled = |e: &anyhow::Error| e.is::<transport::Cancelled>();
        let error = result.err().filter(|e| !cancelled(e));
        match &error {
            Some(e) => self.event(&format!("{e:#}")),
            None => self.event("Connection closed by remote host"),
        }
        if close == 0 && error.is_none() || close == 2 && error.is_none() {
            unsafe { DestroyWindow(h) };
            return;
        }
        *self.title.borrow_mut() = "RS-Putty (inactive)".into();
        *self.icon.borrow_mut() = "RS-Putty (inactive)".into();
        unsafe {
            self.show_title();
            self.menus();
            self.show_pointer(true);
        }
        match error {
            Some(e) => dialog::notify(h, "RS-Putty Fatal Error", &format!("{e:#}"), true),
            None => dialog::notify(h, "RS-Putty", "Connection closed by remote host", false),
        }
        if close == 0 {
            unsafe { DestroyWindow(h) };
        }
    }
    fn send(&self, item: Input) {
        let session = self.session.borrow();
        let Some(session) = &*session else {
            return;
        };
        if self.ready.get() || matches!(item, Input::Size(..)) {
            let _ = session.to.send(item);
        } else {
            self.pending.borrow_mut().push(item);
        }
    }
    /// Shows data in the terminal and does what it asks for.
    fn feed(&self, data: &[u8]) {
        let mut term = self.term.borrow_mut();
        let blinking = (term.real_blink, term.cursor_style);
        term.feed(data);
        let text = term.log.as_mut().map(std::mem::take);
        let blinks = (term.real_blink, term.cursor_style);
        drop(term);
        if let Some(text) = text.filter(|t| !t.is_empty())
            && let Some(Session { log: Some(log), .. }) = &*self.session.borrow()
        {
            log.printable(&text);
        }
        if blinks != blinking {
            unsafe { self.timers() };
        }
        *self.hover.borrow_mut() = None;
        self.actions();
        self.changed();
    }
    fn changed(&self) {
        unsafe { InvalidateRect(self.h.get(), null(), 0) };
    }
    fn actions(&self) {
        let list = std::mem::take(&mut self.term.borrow_mut().actions);
        for action in list {
            unsafe { self.action(action) };
        }
    }
    unsafe fn action(&self, action: Action) {
        let h = self.h.get();
        match action {
            Action::Send(data) => self.send(Input::Data(data)),
            Action::Title(text) => {
                *self.title.borrow_mut() = text;
                self.show_title();
            }
            Action::Icon(text) => {
                *self.icon.borrow_mut() = text;
                self.show_title();
            }
            Action::Resize(cols, rows) => self.resize(cols, rows),
            Action::Bell => self.bell(),
            Action::Minimise(on) => {
                if on != (IsIconic(h) != 0) {
                    ShowWindow(h, if on { SW_MINIMIZE } else { SW_RESTORE });
                }
            }
            Action::Maximise(on) => {
                if self.full.get().is_none() && on != (IsZoomed(h) != 0) {
                    ShowWindow(h, if on { SW_MAXIMIZE } else { SW_RESTORE });
                }
            }
            Action::Move(x, y) => {
                if IsZoomed(h) == 0 && self.full.get().is_none() {
                    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                    SetWindowPos(h, null_mut(), x, y, 0, 0, flags);
                }
            }
            Action::Front(on) => {
                let after = if on { HWND_TOP } else { HWND_BOTTOM };
                SetWindowPos(h, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            }
            Action::Redraw => {
                self.canvas.borrow_mut().rows.clear();
                InvalidateRect(h, null(), 0);
            }
            Action::Print(data) => self.printer.borrow_mut().extend(data),
            Action::PrintEnd => {
                let data = std::mem::take(&mut *self.printer.borrow_mut());
                let name = self.profile.borrow().options.printer.clone();
                let window = h as isize;
                if !data.is_empty() {
                    std::thread::spawn(move || {
                        if let Err(e) = print(&name, &data) {
                            let text = format!("Could not print: {e:#}");
                            dialog::notify(window as HWND, "RS-Putty Error", &text, true);
                        }
                    });
                }
            }
            Action::Reset => {
                let o = self.profile.borrow().options.clone();
                self.ldisc.borrow_mut().configure(&o);
            }
            Action::Selected => {
                let auto = self.profile.borrow().options.auto_copy;
                self.copy(auto);
            }
            Action::Paste => {
                let from = self.profile.borrow().options.mouse_paste;
                self.paste(from);
            }
        }
    }

    // ------------------------------------------------------------- typing
    fn output(&self, out: crate::ldisc::Result) {
        for item in out.send {
            self.send(item);
        }
        if !out.echo.is_empty() {
            self.feed(&out.echo);
        }
    }
    fn typed(&self, data: &[u8], source: Source) {
        if !self.active() {
            return;
        }
        if self.prompt.borrow().is_some() {
            self.answer(data);
            return;
        }
        let mut term = self.term.borrow_mut();
        if source != Source::Paste {
            term.key_event();
        }
        let local = term.local_echo;
        drop(term);
        let out = self.ldisc.borrow_mut().send(data, source);
        self.output(out);
        if local {
            self.feed(data);
        }
        self.changed();
    }
    /// Text from the keyboard, still as characters.
    fn text(&self, text: &str) {
        let bytes = self.term.borrow().encode(text);
        self.typed(&bytes, Source::Typed);
    }
    /// Edits the answer to a question of the login.
    fn answer(&self, data: &[u8]) {
        let mut slot = self.prompt.borrow_mut();
        let mut shown = String::new();
        let text = String::from_utf8_lossy(data).into_owned();
        let mut answer = None;
        if let Some(p) = &mut *slot {
            let width = |c: char| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            for c in text.chars() {
                let mut rub = |p: &mut Prompt| {
                    if let Some(c) = p.text.pop()
                        && p.echo
                    {
                        shown += &"\x08 \x08".repeat(width(c));
                    }
                };
                match c {
                    '\r' | '\n' => {
                        answer = Some(Some(std::mem::take(&mut p.text)));
                        break;
                    }
                    '\x08' | '\x7f' => rub(p),
                    '\x15' | '\x17' => {
                        while !p.text.is_empty() {
                            rub(p)
                        }
                    }
                    '\x03' | '\x04' => {
                        answer = Some(None);
                        break;
                    }
                    c if c.is_control() => {}
                    c => {
                        p.text.push(c);
                        if p.echo {
                            shown.push(c);
                        }
                    }
                }
            }
        }
        if let Some(answer) = answer {
            shown.push_str("\r\n");
            if let Some(p) = slot.take() {
                let _ = p.reply.send(answer);
            }
        }
        drop(slot);
        let bytes = self.term.borrow().encode(&shown);
        self.feed(&bytes);
    }
    unsafe fn mods() -> Mods {
        let down = |key: u16| GetKeyState(key.into()) < 0;
        Mods {
            shift: down(VK_SHIFT),
            ctrl: down(VK_CONTROL),
            alt: down(VK_MENU),
        }
    }
    unsafe fn key(&self, vk: u16, l: isize) -> Key {
        let flags = (l >> 16) as u32;
        let (up, repeat) = (flags & KF_UP != 0, flags & KF_REPEAT != 0);
        let extended = flags & KF_EXTENDED != 0;
        let mut vk = vk;
        let p = self.profile.borrow();
        let o = &p.options;
        let term = self.term.borrow();
        let mut state = [0u8; 256];
        GetKeyboardState(state.as_mut_ptr());
        let down = |state: &[u8; 256], key: u16| state[key as usize] & 0x80 != 0;
        if vk == VK_MENU && extended {
            state[VK_RMENU as usize] = state[VK_MENU as usize];
        }
        // Num Lock is a function key of the VT keypad
        if (o.fkeys == 3 || o.fkeys <= 1 && term.application_keypad())
            && vk == VK_NUMLOCK
            && !down(&state, VK_SHIFT)
        {
            vk = VK_EXECUTE;
            if !up && !repeat {
                state[VK_NUMLOCK as usize] ^= 1;
            }
        }
        SetKeyboardState(state.as_ptr());
        if term.repeat_off && !up && repeat {
            return Key::Nothing;
        }
        let mut left_alt = flags & KF_ALTDOWN != 0 && !down(&state, VK_RMENU);
        // Tell Ctrl+Alt from AltGr
        if left_alt && down(&state, VK_CONTROL) {
            if o.ctrl_alt {
                state[VK_MENU as usize] = 0;
            } else {
                state[VK_RMENU as usize] = 0x80;
                left_alt = false;
            }
        }
        let mut m = Mods {
            shift: down(&state, VK_SHIFT),
            ctrl: down(&state, VK_CONTROL),
            alt: left_alt,
        };
        if self.compose.get() == 0 {
            let altgr = o.compose && vk == VK_MENU && extended;
            self.compose_key
                .set(if altgr || vk == VK_APPS { vk } else { 0 });
        }
        if vk != 0 && vk == self.compose_key.get() {
            self.compose.set(match (self.compose.get(), up) {
                (0, false) if !repeat => 1,
                (1, true) => 2,
                (1, false) if repeat => 1,
                _ => 0,
            });
        } else if self.compose.get() == 1 && vk != VK_CONTROL {
            self.compose.set(0);
        }
        if self.compose.get() > 1 && left_alt {
            self.compose.set(0);
        }
        // The keypad sends its own keys while Num Lock is off
        let own_keypad = left_alt
            || term.application_keypad() && o.fkeys != 2
            || o.fkeys == 3
            || term.nethack()
            || self.compose.get() != 0;
        if own_keypad && !extended {
            let numeric = match vk {
                VK_INSERT => VK_NUMPAD0,
                VK_END => VK_NUMPAD1,
                VK_DOWN => VK_NUMPAD2,
                VK_NEXT => VK_NUMPAD3,
                VK_LEFT => VK_NUMPAD4,
                VK_CLEAR => VK_NUMPAD5,
                VK_RIGHT => VK_NUMPAD6,
                VK_HOME => VK_NUMPAD7,
                VK_UP => VK_NUMPAD8,
                VK_PRIOR => VK_NUMPAD9,
                VK_DELETE => VK_DECIMAL,
                _ => 0,
            };
            if numeric != 0 {
                m.shift |= state[VK_NUMLOCK as usize] & 1 != 0;
                vk = numeric;
            }
        }
        if !up && !down(&state, VK_RMENU) && self.compose.get() == 0 {
            // Windows of this process may run code that needs these
            let (scroll, rows) = (self.h.get(), term.rows);
            let _ = rows;
            let bar = |code: i32| {
                PostMessageW(scroll, WM_VSCROLL, code as usize, 0);
                Key::Nothing
            };
            let typed = |bytes: &[u8]| {
                let mut out = if left_alt { vec![0x1b] } else { vec![] };
                out.extend(bytes);
                Key::Bytes(out, Source::Typed)
            };
            let special = |bytes: &[u8]| {
                let mut out = if left_alt { vec![0x1b] } else { vec![] };
                out.extend(bytes);
                Key::Bytes(out, Source::Key)
            };
            let coded = |(bytes, consumed): terminal::Code| {
                let mut out = if left_alt && !consumed {
                    vec![0x1b]
                } else {
                    vec![]
                };
                out.extend(bytes);
                Key::Bytes(out, Source::Typed)
            };
            match (vk, m.shift, m.ctrl) {
                (VK_PRIOR, true, false) => return bar(SB_PAGEUP),
                (VK_NEXT, true, false) => return bar(SB_PAGEDOWN),
                (VK_PRIOR, false, true) => return bar(SB_LINEUP),
                (VK_NEXT, false, true) => return bar(SB_LINEDOWN),
                (VK_PRIOR, true, true) => return bar(SB_TOP),
                (VK_NEXT, true, true) => return bar(SB_BOTTOM),
                (VK_INSERT, false, true) => {
                    if o.ins_paste == 2 {
                        PostMessageW(scroll, WM_COMMAND, COPY, 0);
                    }
                    return Key::Nothing;
                }
                (VK_INSERT, true, false) => {
                    PostMessageW(scroll, WM_COMMAND, PASTE, o.ins_paste as isize + 1);
                    return Key::Nothing;
                }
                (VK_C, true, true) => {
                    if o.cv_paste == 2 {
                        PostMessageW(scroll, WM_COMMAND, COPY, 0);
                    }
                    return Key::Nothing;
                }
                (VK_V, true, true) => {
                    PostMessageW(scroll, WM_COMMAND, PASTE, o.cv_paste as isize + 1);
                    return Key::Nothing;
                }
                (VK_F4, ..) if left_alt && o.alt_f4 => return Key::System,
                (VK_SPACE, ..) if left_alt && o.alt_space => {
                    PostMessageW(scroll, WM_SYSCOMMAND, SC_KEYMENU as usize, 32);
                    return Key::Nothing;
                }
                (VK_RETURN, ..) if left_alt && o.alt_enter && o.resize != 3 => {
                    if !repeat {
                        PostMessageW(scroll, WM_COMMAND, FULL_SCREEN, 0);
                    }
                    return Key::Nothing;
                }
                (VK_PAUSE, false, true) => {
                    drop(term);
                    self.term.borrow_mut().toggle_keypad();
                    return Key::Nothing;
                }
                (VK_BACK, shift, false) => {
                    let delete = !o.backspace != shift;
                    return special(if delete { b"\x7f" } else { b"\x08" });
                }
                (VK_TAB, true, false) => return typed(b"\x1b[Z"),
                (VK_SPACE, false, true) => return typed(b"\0"),
                (VK_SPACE, true, true) => {
                    let space = term.encode("\u{a0}");
                    return typed(&space);
                }
                (VK_CANCEL, false, true) => {
                    self.send(Input::Special(Special::Break));
                    return Key::Nothing;
                }
                (VK_PAUSE, ..) => return special(b"\x1a"),
                (VK_2..=VK_8, false, true) => {
                    return typed(&[b"\0\x1b\x1c\x1d\x1e\x1f\x7f"[(vk - VK_2) as usize]]);
                }
                (VK_OEM_MINUS | VK_OEM_2, false, true) => return typed(b"\x1f"),
                (VK_OEM_8 | VK_OEM_5, false, true) => return typed(b"\x1c"),
                (VK_OEM_7, true, true) => return typed(b"\x1e"),
                _ => {}
            }
            let numpad = match vk {
                VK_NUMPAD0..=VK_NUMPAD9 => char::from(b'0' + (vk - VK_NUMPAD0) as u8),
                VK_DECIMAL => '.',
                VK_ADD => '+',
                VK_SUBTRACT => '-',
                VK_MULTIPLY => '*',
                VK_DIVIDE => '/',
                VK_EXECUTE => 'G',
                VK_RETURN if extended => '\r',
                _ => '\0',
            };
            if numpad != '\0' {
                if left_alt && numpad != '\r' {
                    // Alt and digits type a character by its number
                    self.alt_number.set(match numpad.to_digit(10) {
                        Some(n) => self.alt_number.get().wrapping_mul(10).wrapping_add(n),
                        None => 0,
                    });
                } else if let Some(bytes) = term.keypad(numpad, m) {
                    return typed(&bytes);
                }
            }
            let edit = match vk {
                VK_HOME => Some(Edit::Home),
                VK_END => Some(Edit::End),
                VK_INSERT => Some(Edit::Insert),
                VK_DELETE => Some(Edit::Delete),
                VK_PRIOR => Some(Edit::PageUp),
                VK_NEXT => Some(Edit::PageDown),
                _ => None,
            };
            match vk {
                VK_F1..=VK_F20 => return coded(term.function((vk - VK_F1) as usize + 1, m)),
                VK_UP => return coded(term.arrow('A', m)),
                VK_DOWN => return coded(term.arrow('B', m)),
                VK_RIGHT => return coded(term.arrow('C', m)),
                VK_LEFT => return coded(term.arrow('D', m)),
                VK_CLEAR => return coded(term.arrow('G', m)),
                VK_RETURN if m.shift || m.ctrl || !term.cr_newline => return special(b"\r"),
                VK_RETURN => return typed(b"\r\n"),
                _ => {}
            }
            if let Some(edit) = edit.filter(|_| !m.ctrl) {
                return coded(term.editing(edit, m));
            }
        }
        // The rest depends on the keyboard layout
        let mut caps = false;
        if state[VK_CAPITAL as usize] != 0 && o.caps_cyrillic {
            caps = !left_alt;
            state[VK_CAPITAL as usize] = 0;
        }
        let alt_only = o.alt_only;
        drop(term);
        drop(p);
        let scan = flags & (KF_UP | KF_EXTENDED | 0xff);
        let mut buf = [0u16; 8];
        let layout = GetKeyboardLayout(0);
        let n = ToUnicodeEx(
            vk.into(),
            scan,
            state.as_ptr(),
            buf.as_mut_ptr(),
            8,
            0,
            layout,
        );
        if n > 0 {
            for c in char::decode_utf16(buf[..n as usize].iter().copied()).flatten() {
                match self.compose.get() {
                    2 if (' '..'\x7f').contains(&c) => {
                        self.compose_first.set(c);
                        self.compose.set(3);
                        continue;
                    }
                    3 if (' '..'\x7f').contains(&c) => {
                        self.compose.set(0);
                        match keys::compose(self.compose_first.get(), c) {
                            Some(c) => self.text(&c.to_string()),
                            None => {
                                MessageBeep(MB_ICONHAND);
                            }
                        }
                        continue;
                    }
                    _ => self.compose.set(0),
                }
                if up {
                    // Windows reports the character typed with Alt and digits here
                    let number = self.alt_number.replace(0);
                    let c = char::from_u32(number).filter(|_| number != 0).unwrap_or(c);
                    self.text(&c.to_string());
                    continue;
                }
                let c = if caps { keys::cyrillic(c) } else { c };
                let mut text = String::new();
                if left_alt {
                    text.push('\x1b');
                }
                text.push(c);
                self.text(&text);
            }
            self.show_pointer(false);
            return Key::Nothing;
        }
        if vk == VK_MENU && !alt_only {
            // A lone Alt must not open the menu
            if up && let Some(c) = char::from_u32(self.alt_number.replace(0)).filter(|c| *c != '\0')
            {
                self.text(&c.to_string());
            }
            return Key::Nothing;
        }
        Key::System
    }
    /// A character that Windows already translated, from an input method for instance.
    fn unit(&self, unit: u16) {
        let lead = self.lead.replace(0);
        if (0xd800..0xdc00).contains(&unit) {
            self.lead.set(unit);
            return;
        }
        let units = [lead, unit];
        let units = if lead == 0 { &units[1..] } else { &units[..] };
        let text = String::from_utf16_lossy(units);
        self.text(&text);
    }

    // ------------------------------------------------------------- clipboard
    fn copy(&self, system: bool) {
        let term = self.term.borrow();
        let lines = term.selection();
        let text = term.plain_text(&lines);
        let rtf = (system && term.options().rtf).then(|| rtf(&term, &lines));
        drop(term);
        if text.is_empty() {
            return;
        }
        if system {
            self.own_clipboard.set(true);
            unsafe { set_clipboard(self.h.get(), &text, rtf.as_deref()) };
            self.own_clipboard.set(false);
        }
        *self.copied.borrow_mut() = text;
    }
    /// Pastes the last selection (1) or the clipboard (2).
    fn paste(&self, from: u8) {
        let text = match from {
            1 => self.copied.borrow().clone(),
            2 => unsafe { get_clipboard(self.h.get()) },
            _ => return,
        };
        if !text.is_empty() {
            let bytes = self.term.borrow().paste(&text);
            self.typed(&bytes, Source::Paste);
        }
    }

    // ------------------------------------------------------------- drawing
    fn row(&self, y: i32) -> Row {
        let term = self.term.borrow();
        let o = term.options();
        let line = term.line(y + term.view);
        let n = if line.size == Size::Normal {
            line.cells.len()
        } else {
            line.cells.len().div_ceil(2)
        };
        let (at, pending) = term.cursor();
        let cursor = (at.y == y + term.view && term.cursor_on).then_some(at.x as usize);
        let focus = self.focus.get();
        let (shape, blinks) = self.cursor_look(&term);
        let blinking = blinks && focus && !self.blink.get();
        let hover = self.hover.borrow();
        let page = if term.reverse_video != self.flash.get() {
            terminal::FG
        } else {
            terminal::BG
        };
        let cursor = cursor.filter(|_| !blinking);
        let (bold_font, bold_colour) = (o.bold != 1, o.bold != 0);
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(n);
        let mut shaped = vec![];
        // Without the reordering the letters stay apart, but keep their joined shapes
        if o.no_bidi && !o.no_shaping {
            shaped = line.cells.iter().map(|c| c.c).collect();
            crate::bidi::shape(&mut shaped);
        }
        for (x, cell) in line.cells[..n].iter().enumerate() {
            let own = |index: u32| match index {
                _ if !o.ansi_colours && index < 256 => None,
                16..=255 if !o.colours_256 => None,
                _ if index & terminal::RGB != 0 && !o.true_colour => None,
                _ => Some(index),
            };
            let mut fg = own(cell.fg).unwrap_or(terminal::FG);
            let mut bg = own(cell.bg).unwrap_or(terminal::BG);
            let mut flags = cell.flags;
            if term.selected(y + term.view, x as i32) {
                flags ^= terminal::REVERSE;
            }
            if term.reverse_video != self.flash.get() {
                flags ^= terminal::REVERSE;
            }
            let mut c = shaped.get(x).copied().unwrap_or(cell.c);
            let mut marks = cell.marks.clone();
            if term.real_blink && flags & terminal::BLINK != 0 {
                flags &= !terminal::BLINK;
                if focus && self.text_hidden.get() && c != terminal::WIDE {
                    (c, marks) = (' ', None);
                }
            }
            if flags & terminal::HIDDEN != 0 && c != terminal::WIDE {
                (c, marks) = (' ', None);
            }
            if flags & terminal::REVERSE != 0 {
                (fg, bg) = (bg, fg);
            }
            let mut mark = Mark::None;
            let mut dim = flags & terminal::DIM != 0;
            let here = cursor.is_some_and(|at| at == x || c == terminal::WIDE && at + 1 == x);
            if here {
                let block = shape == 0 || term.big_cursor;
                match (block, shape) {
                    (true, _) if focus => {
                        (fg, bg) = (terminal::CURSOR_FG, terminal::CURSOR_BG);
                        flags &= !(terminal::BOLD | terminal::BLINK);
                        dim = false;
                    }
                    (true, _) => mark = Mark::Outline,
                    (_, 1) => mark = Mark::Under(focus),
                    _ => mark = Mark::Bar(focus, pending),
                }
            }
            let brighter = |n: u32| match n {
                0..=15 => n | 8,
                256..=259 => n | 1,
                _ => n,
            };
            if bold_colour && flags & terminal::BOLD != 0 {
                fg = brighter(fg);
            }
            if bold_colour && flags & terminal::BLINK != 0 {
                bg = brighter(bg);
            }
            let mut rgb = self.rgb(&term, fg);
            if dim {
                rgb = rgb.map(|n| (u16::from(n) * 2 / 3) as u8);
            }
            let mut style = 0;
            for (flag, bit) in [
                (terminal::STRIKE, render::STRIKE),
                (terminal::OVERLINE, render::OVERLINE),
                (terminal::ITALIC, render::ITALIC),
            ] {
                if flags & flag != 0 {
                    style |= bit;
                }
            }
            if bold_font && cell.flags & terminal::BOLD != 0 {
                style |= render::BOLD;
            }
            let at = Pos {
                y: y + term.view,
                x: x as i32,
            };
            let hovered = hover.as_ref().is_some_and(|(a, b, _)| *a <= at && at < *b);
            let under = if flags & terminal::UNDERLINE != 0 {
                match (flags & terminal::LINE_SHAPE) >> terminal::LINE_SHIFT {
                    1 => Underline::Double,
                    2 => Underline::Curly,
                    3 => Underline::Dotted,
                    4 => Underline::Dashed,
                    _ => Underline::Single,
                }
            } else if hovered {
                Underline::Single
            } else if cell.link != 0 {
                Underline::Dotted
            } else {
                Underline::None
            };
            let line = match own(cell.line) {
                Some(n) if cell.line != terminal::SAME => self.rgb(&term, n),
                _ => rgb,
            };
            glyphs.push(Glyph {
                c,
                marks,
                fg: rgb,
                bg: (bg != page).then(|| self.rgb(&term, bg)),
                style,
                under,
                line,
                mark,
            });
        }
        if let Some(order) = term.visual_order(&line)
            && order.len() == glyphs.len()
        {
            glyphs = order.iter().map(|i| glyphs[*i].clone()).collect();
            for x in 1..glyphs.len() {
                // Wide characters keep their first half on the left
                let before = x >= 2 && glyphs[x - 2].c != terminal::WIDE;
                if glyphs[x - 1].c == terminal::WIDE && (x == 1 || !before) {
                    glyphs.swap(x - 1, x);
                }
            }
        }
        (line.size, glyphs)
    }
    fn rgb(&self, term: &Terminal, index: u32) -> [u8; 3] {
        if term.options().system_colours && (256..262).contains(&index) {
            let system = match index {
                terminal::FG | terminal::FG_BOLD => COLOR_WINDOWTEXT,
                terminal::BG | terminal::BG_BOLD => COLOR_WINDOW,
                terminal::CURSOR_FG => COLOR_HIGHLIGHTTEXT,
                _ => COLOR_HIGHLIGHT,
            };
            let c = unsafe { GetSysColor(system) };
            return [c as u8, (c >> 8) as u8, (c >> 16) as u8];
        }
        term.colour(index)
    }
    /// Shape of the cursor and whether it blinks.
    fn cursor_look(&self, term: &Terminal) -> (u8, bool) {
        let o = term.options();
        term.cursor_style.unwrap_or((o.cursor, o.blink))
    }
    unsafe fn paint(&self) {
        let h = self.h.get();
        let mut ps = PAINTSTRUCT::default();
        BeginPaint(h, &mut ps);
        EndPaint(h, &ps);
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        if IsIconic(h) != 0 || r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let term = self.term.borrow();
        if term.busy.is_some_and(|t| t.elapsed().as_millis() < 200) {
            // The program will say when this picture is complete
            SetTimer(h, TIMER_BUSY, 50, None);
            return;
        }
        let (back, fore) = if term.reverse_video != self.flash.get() {
            (terminal::FG, terminal::BG)
        } else {
            (terminal::BG, terminal::FG)
        };
        let p = self.profile.borrow();
        let frame = Frame {
            size: (r.right, r.bottom),
            offset: self.offset.get(),
            grid: (term.cols, term.rows),
            back: self.rgb(&term, back),
            fore: self.rgb(&term, fore),
            cursor: self.rgb(&term, terminal::CURSOR_BG),
            opacity: f32::from(p.options.opacity.min(100)) / 100.0,
            bar: self.bar(&term),
            sunken: p.options.sunken,
            thin: (self.dpi.get() / 96).max(1),
        };
        drop((term, p));
        let shown = self
            .canvas
            .borrow_mut()
            .show(h as isize, &frame, |y| self.row(y));
        if let Err(e) = shown
            && !self.broken.replace(true)
        {
            self.event(&format!("Could not draw the window: {e:#}"));
        }
        self.painted.set(Instant::now());
        if self.frame_colour.replace(Some(frame.back)) != Some(frame.back) {
            self.frame(frame.back, frame.fore);
        }
        self.caret();
    }
    /// Gives the border and the title the colours of the terminal.
    unsafe fn frame(&self, back: [u8; 3], fore: [u8; 3]) {
        let h = self.h.get();
        let light = back.iter().map(|n| u32::from(*n)).sum::<u32>() > 384;
        attribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, !light as u32);
        attribute(h, DWMWA_CAPTION_COLOR, colour(back));
        attribute(h, DWMWA_TEXT_COLOR, colour(fore));
        let kind = self.profile.borrow().options.backdrop;
        let edge = if kind == 0 { 0 } else { -1 };
        let margins = MARGINS {
            cxLeftWidth: edge,
            cxRightWidth: edge,
            cyTopHeight: edge,
            cyBottomHeight: edge,
        };
        DwmExtendFrameIntoClientArea(h, &margins);
        let kind = match kind {
            1 => DWMSBT_TRANSIENTWINDOW,
            2 => DWMSBT_MAINWINDOW,
            _ => DWMSBT_NONE,
        };
        attribute(h, DWMWA_SYSTEMBACKDROP_TYPE, kind as u32);
    }
    /// Moves the invisible system caret, which input methods and screen readers follow.
    unsafe fn caret(&self) {
        if !self.focus.get() {
            return;
        }
        let term = self.term.borrow();
        let (at, _) = term.cursor();
        let view = term.view;
        drop(term);
        let canvas = self.canvas.borrow();
        let (dx, dy) = self.offset.get();
        let (x, y) = (dx + at.x * canvas.w, dy + (at.y - view) * canvas.h);
        drop(canvas);
        SetCaretPos(x, y);
        let ime = ImmGetContext(self.h.get());
        if !ime.is_null() {
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x, y },
                ..Default::default()
            };
            ImmSetCompositionWindow(ime, &form);
            let mut font = LOGFONTW {
                lfHeight: self.canvas.borrow().h * 4 / 5,
                lfCharSet: DEFAULT_CHARSET,
                ..Default::default()
            };
            let name = wide(&self.profile.borrow().options.font);
            for (to, unit) in font.lfFaceName[..31].iter_mut().zip(name) {
                *to = unit;
            }
            ImmSetCompositionFontW(ime, &font);
            ImmReleaseContext(self.h.get(), ime);
        }
    }
    unsafe fn timers(&self) {
        let h = self.h.get();
        let blink = self.cursor_look(&self.term.borrow()).1 && self.focus.get();
        self.blink.set(true);
        self.text_hidden.set(false);
        if blink {
            let period = match GetCaretBlinkTime() {
                0 | u32::MAX => 530,
                n => n,
            };
            SetTimer(h, TIMER_CURSOR, period, None);
        } else {
            KillTimer(h, TIMER_CURSOR);
        }
        if self.term.borrow().real_blink && self.focus.get() {
            SetTimer(h, TIMER_TEXT, 450, None);
        } else {
            KillTimer(h, TIMER_TEXT);
        }
        InvalidateRect(h, null(), 0);
    }
    unsafe fn bell(&self) {
        let h = self.h.get();
        let p = self.profile.borrow();
        let (kind, file, taskbar) = (
            p.options.bell,
            p.options.bell_file.clone(),
            p.options.bell_taskbar,
        );
        drop(p);
        match kind {
            1 => {
                MessageBeep(MB_OK);
            }
            2 => {
                self.flash.set(true);
                InvalidateRect(h, null(), 0);
                SetTimer(h, TIMER_BELL, 100, None);
            }
            3 => {
                std::thread::spawn(|| Beep(800, 100));
            }
            4 => {
                let name = wide(&file);
                if PlaySoundW(name.as_ptr(), null_mut(), SND_ASYNC | SND_FILENAME) == 0 {
                    let text =
                        format!("Unable to play sound file\n{file}\nUsing default sound instead");
                    self.profile.borrow_mut().options.bell = 1;
                    dialog::notify(h, "RS-Putty Sound Error", &text, true);
                }
            }
            _ => {}
        }
        if taskbar != 0 && !self.focus.get() && !self.flashing.replace(true) {
            let info = FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd: h,
                dwFlags: if taskbar == 1 {
                    FLASHW_ALL | FLASHW_TIMER
                } else {
                    FLASHW_ALL
                },
                uCount: if taskbar == 1 { 0 } else { 1 },
                dwTimeout: 0,
            };
            FlashWindowEx(&info);
        }
    }

    // ------------------------------------------------------------- size
    fn gap(&self) -> i32 {
        let gap = self.profile.borrow().options.gap.min(200) as i32;
        gap * self.dpi.get() / 96
    }
    /// Space at the left and right of the text, and both above and below.
    fn margins(&self) -> (i32, i32, i32) {
        let gap = self.gap();
        let bar = if self.has_bar() { self.bar_width() } else { 0 };
        (gap, gap.max(bar), gap)
    }
    unsafe fn zoomed(&self) -> bool {
        self.full.get().is_some() || IsZoomed(self.h.get()) != 0
    }
    /// Whether a new window size changes the font instead of the columns.
    unsafe fn scales(&self) -> bool {
        match self.profile.borrow().options.resize {
            1 => true,
            2 => self.zoomed(),
            _ => false,
        }
    }
    unsafe fn load_fonts(&self, picked: (i32, i32)) {
        let p = self.profile.borrow();
        let o = &p.options;
        let points = (o.font_size as i32 + self.zoom.get()).clamp(4, 96);
        let look = Look {
            font: o.font.clone(),
            size: (points * self.dpi.get()) as f32 / 72.0,
            bold: o.font_bold,
            quality: o.font_quality,
            ligatures: o.ligatures,
            own_shapes: o.own_shapes,
            join: !o.no_shaping && !o.no_bidi,
            cell: picked,
        };
        drop(p);
        let loaded = self.canvas.borrow_mut().load(look);
        if let Err(e) = loaded {
            self.event(&format!("Could not load the font: {e:#}"));
        }
        InvalidateRect(self.h.get(), null(), 0);
    }
    /// Makes the text larger or smaller in the same window. Zero restores its size.
    unsafe fn change_zoom(&self, step: i32) {
        let size = self.profile.borrow().options.font_size as i32;
        let zoom = if step == 0 {
            0
        } else {
            (size + self.zoom.get() + step).clamp(4, 96) - size
        };
        if self.zoom.replace(zoom) == zoom || self.scales() {
            return;
        }
        self.load_fonts((0, 0));
        if self.profile.borrow().options.resize == 3 {
            self.fit();
        } else {
            self.sized();
        }
    }
    /// Gives the window the size that its columns and rows need.
    unsafe fn fit(&self) {
        let h = self.h.get();
        let term = self.term.borrow();
        let (cols, rows) = (term.cols, term.rows);
        drop(term);
        let canvas = self.canvas.borrow();
        let (w, t) = (canvas.w * cols, canvas.h * rows);
        drop(canvas);
        let (left, right, above) = self.margins();
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        GetWindowRect(h, &mut outer);
        GetClientRect(h, &mut inner);
        let extra = (
            outer.right - outer.left - inner.right,
            outer.bottom - outer.top - inner.bottom,
        );
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        let size = (w + left + right + extra.0, t + 2 * above + extra.1);
        if size == (outer.right - outer.left, outer.bottom - outer.top) {
            self.sized();
        } else {
            SetWindowPos(h, null_mut(), 0, 0, size.0, size.1, flags);
        }
    }
    /// The server or the settings asked for another number of columns and rows.
    unsafe fn resize(&self, cols: u16, rows: u16) {
        let mode = self.profile.borrow().options.resize;
        if mode == 3 || mode != 1 && self.zoomed() {
            return;
        }
        self.term.borrow_mut().resize(cols, rows);
        self.tell_size();
        if mode == 1 {
            self.sized();
        } else {
            self.fit();
        }
    }
    fn tell_size(&self) {
        let term = self.term.borrow();
        let size = (term.cols as u16, term.rows as u16);
        drop(term);
        if !self.sizing.get() && self.sent_size.replace(size) != size {
            self.send(Input::Size(size.0, size.1));
        }
    }
    /// The client area changed: adapt the terminal or the font.
    unsafe fn sized(&self) {
        let h = self.h.get();
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        if IsIconic(h) != 0 || r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let (left, right, above) = self.margins();
        let room = (
            (r.right - left - right).max(1),
            (r.bottom - 2 * above).max(1),
        );
        let term = self.term.borrow();
        let (mut cols, mut rows) = (term.cols, term.rows);
        drop(term);
        let fixed = self.profile.borrow().options.resize == 3;
        if self.scales() {
            let picked = ((room.0 / cols).max(1), (room.1 / rows).max(1));
            if self.canvas.borrow().picked != picked {
                self.load_fonts(picked);
            }
        } else if self.canvas.borrow().picked.0 != 0 {
            self.load_fonts((0, 0));
        }
        let canvas = self.canvas.borrow();
        let (w, t) = (canvas.w, canvas.h);
        drop(canvas);
        if !self.scales() && !fixed {
            (cols, rows) = ((room.0 / w).max(1), (room.1 / t).max(1));
            self.term.borrow_mut().resize(cols as u16, rows as u16);
        }
        self.offset.set(if self.zoomed() || self.scales() {
            (
                left + ((room.0 - w * cols) / 2).max(0),
                above + ((room.1 - t * rows) / 2).max(0),
            )
        } else {
            (left, above)
        });
        self.term.borrow_mut().info.pixels = (r.right, r.bottom);
        self.tell_size();
        self.changed();
    }
    /// Keeps whole columns while the window is dragged by its border.
    unsafe fn sizing(&self, edge: u32, r: &mut RECT) -> isize {
        let h = self.h.get();
        let mode = self.profile.borrow().options.resize;
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        GetWindowRect(h, &mut outer);
        GetClientRect(h, &mut inner);
        let (left, right, above) = self.margins();
        let extra = (
            outer.right - outer.left - inner.right + left + right,
            outer.bottom - outer.top - inner.bottom + 2 * above,
        );
        let term = self.term.borrow();
        let canvas = self.canvas.borrow();
        let step = if mode == 1 {
            (term.cols, term.rows)
        } else {
            (canvas.w, canvas.h)
        };
        drop((term, canvas));
        let (w, t) = (r.right - r.left - extra.0, r.bottom - r.top - extra.1);
        let n = (
            ((w + step.0 / 2) / step.0).max(1),
            ((t + step.1 / 2) / step.1).max(1),
        );
        if mode != 1 {
            self.tip(n.0, n.1);
        }
        let (w, t) = (n.0 * step.0 + extra.0, n.1 * step.1 + extra.1);
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right - w;
        } else {
            r.right = r.left + w;
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom - t;
        } else {
            r.bottom = r.top + t;
        }
        1
    }
    /// Shows the size of the terminal next to the window.
    unsafe fn tip(&self, cols: i32, rows: i32) {
        let text = wide(&format!("{cols}x{rows}"));
        let mut tip = self.tip.get();
        if tip.is_null() {
            let mut r = RECT::default();
            GetWindowRect(self.h.get(), &mut r);
            let px = |n: i32| n * self.dpi.get() / 96;
            tip = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                wide("Static").as_ptr(),
                text.as_ptr(),
                // SS_CENTER and SS_CENTERIMAGE
                WS_POPUP | WS_BORDER | 0x201,
                r.left + px(8),
                (r.top - px(26)).max(0),
                px(72),
                px(22),
                self.h.get(),
                null_mut(),
                null_mut(),
                null(),
            );
            SendMessageW(tip, WM_SETFONT, dialog::font(self.h.get()) as usize, 0);
            ShowWindow(tip, SW_SHOWNOACTIVATE);
            self.tip.set(tip);
        }
        SetWindowTextW(tip, text.as_ptr());
    }
    unsafe fn full_screen(&self) {
        let h = self.h.get();
        if let Some((style, place)) = self.full.take() {
            SetWindowLongPtrW(h, GWL_STYLE, style);
            SetWindowPlacement(h, &place);
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
            SetWindowPos(h, null_mut(), 0, 0, 0, 0, flags);
            self.sized();
        } else {
            let mut place = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            GetWindowPlacement(h, &mut place);
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            self.full.set(Some((style, place)));
            let new = style as u32 & !(WS_CAPTION | WS_THICKFRAME);
            SetWindowLongPtrW(h, GWL_STYLE, new as isize);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info);
            let r = info.rcMonitor;
            let flags = SWP_FRAMECHANGED | SWP_SHOWWINDOW;
            let size = (r.right - r.left, r.bottom - r.top);
            SetWindowPos(h, HWND_TOP, r.left, r.top, size.0, size.1, flags);
        }
        self.changed();
        self.check_menus();
    }
    fn has_bar(&self) -> bool {
        let o = &self.profile.borrow().options;
        if self.full.get().is_some() {
            o.scrollbar_full
        } else {
            o.scrollbar
        }
    }
    fn bar_width(&self) -> i32 {
        14 * self.dpi.get() / 96
    }
    /// The scrollbar, unless there is nothing to scroll.
    fn bar(&self, term: &Terminal) -> Option<Bar> {
        let above = term.above();
        let all = (above + term.rows) as f32;
        (above > 0 && self.has_bar()).then(|| Bar {
            top: (above + term.view) as f32 / all,
            part: term.rows as f32 / all,
            hot: self.bar_hot.get() || self.bar_held.get().is_some(),
            width: self.bar_width(),
        })
    }
    /// Handles the mouse over the scrollbar. Returns whether it was there.
    unsafe fn bar_mouse(&self, msg: u32, w: usize, l: isize) -> bool {
        let h = self.h.get();
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        let (x, y) = (low(l), high(l) as f32);
        let mut term = self.term.borrow_mut();
        let bar = self.bar(&term);
        let (above, rows) = (term.above(), term.rows);
        if let Some(from) = self.bar_held.get() {
            match (msg, bar) {
                (WM_MOUSEMOVE, Some(bar)) if w & 1 != 0 => {
                    let height = r.bottom as f32;
                    let room = (height - bar.thumb(height).1).max(1.0);
                    let line = (y - from) / room * above as f32;
                    term.scroll_to(line.round() as i32 - above);
                }
                (WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN, _) => {}
                _ => {
                    self.bar_held.set(None);
                    ReleaseCapture();
                }
            }
            drop(term);
            self.changed();
            return true;
        }
        let free = GetCapture() != h;
        let inside = bar.is_some() && free && x >= r.right - self.bar_width() && x < r.right;
        if self.bar_hot.replace(inside) != inside {
            self.changed();
        }
        if msg == WM_MOUSEMOVE {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
        let Some(bar) = bar.filter(|_| inside) else {
            return false;
        };
        if msg == WM_LBUTTONDOWN {
            let (top, length) = bar.thumb(r.bottom as f32);
            let page = (rows - 1).max(1);
            if y < top {
                term.scroll_view(-page);
            } else if y > top + length {
                term.scroll_view(page);
            } else {
                self.bar_held.set(Some(y - top));
                SetCapture(h);
            }
            drop(term);
            self.changed();
        }
        true
    }

    // ------------------------------------------------------------- mouse
    unsafe fn show_pointer(&self, on: bool) {
        let hide = !on && self.profile.borrow().options.hide_pointer;
        if self.pointer_hidden.replace(hide) != hide {
            self.pointer();
        }
    }
    unsafe fn pointer(&self) {
        let raw = self.term.borrow().raw_mouse(false);
        let open = self.hover.borrow().is_some() && GetKeyState(VK_CONTROL.into()) < 0;
        let shape = if open {
            IDC_HAND
        } else if raw || self.bar_hot.get() {
            IDC_ARROW
        } else {
            IDC_IBEAM
        };
        SetCursor(if self.pointer_hidden.get() {
            null_mut()
        } else {
            LoadCursorW(null_mut(), shape)
        });
    }
    fn place(&self, l: isize) -> (i32, i32) {
        let canvas = self.canvas.borrow();
        let (dx, dy) = self.offset.get();
        (
            (low(l) - dx).div_euclid(canvas.w),
            (high(l) - dy).div_euclid(canvas.h),
        )
    }
    fn role(&self, b: Button) -> Role {
        let xterm = self.profile.borrow().options.mouse == 2;
        match (b, xterm) {
            (Button::Left, _) => Role::Select,
            (Button::Middle, false) | (Button::Right, true) => Role::Extend,
            (Button::Middle, true) | (Button::Right, false) => Role::Paste,
            _ => Role::None,
        }
    }
    fn mouse(&self, b: Button, press: Press, (x, y): (i32, i32), m: Mods) {
        let role = self.role(b);
        self.term.borrow_mut().mouse(b, role, press, x, y, m);
        self.actions();
        if press != Press::Move {
            self.changed();
        }
    }
    unsafe fn button(&self, msg: u32, w: usize, l: isize) {
        let h = self.h.get();
        let mut m = Self::mods();
        (m.shift, m.ctrl) = (w & 4 != 0, w & 8 != 0);
        self.show_pointer(true);
        if self.bar_mouse(msg, w, l) {
            return;
        }
        if msg == WM_LBUTTONUP && self.link_click.take() {
            return;
        }
        if msg == WM_LBUTTONDOWN && m.ctrl {
            self.look_for_link(self.place(l), m.shift);
            let link = self.hover.borrow().as_ref().map(|l| l.2.clone());
            if let Some(link) = link {
                self.link_click.set(true);
                self.open_link(&link);
                return;
            }
        }
        let menu = m.ctrl || self.profile.borrow().options.mouse == 0;
        if msg == WM_RBUTTONDOWN && menu {
            let mut at = POINT::default();
            GetCursorPos(&mut at);
            self.saved_sessions();
            TrackPopupMenu(
                self.popup.get(),
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                0,
                h,
                null(),
            );
            return;
        }
        let (b, down) = match msg {
            WM_LBUTTONDOWN => (Button::Left, true),
            WM_MBUTTONDOWN => (Button::Middle, true),
            WM_RBUTTONDOWN => (Button::Right, true),
            WM_LBUTTONUP => (Button::Left, false),
            WM_MBUTTONUP => (Button::Middle, false),
            _ => (Button::Right, false),
        };
        if !down {
            // Nothing but the released button matters once all of them are up
            if w & (1 | 2 | 16) == 0 {
                ReleaseCapture();
            }
            return self.mouse(b, Press::Release, self.place(l), m);
        }
        // The top left corner of a full screen window opens the menu
        if self.full.get().is_some() && b == Button::Left && (low(l), high(l)) == (0, 0) {
            SendMessageW(h, WM_SYSCOMMAND, SC_MOUSEMENU as usize, 0);
            return;
        }
        let now = GetMessageTime();
        let (last, time, before) = self.last_click.get();
        let raw = self.term.borrow().raw_mouse(m.shift);
        let fast = now.wrapping_sub(time) < GetDoubleClickTime() as i32;
        let press = match before {
            Press::Click if !raw && last == b && fast => Press::Double,
            Press::Double if !raw && last == b && fast => Press::Triple,
            _ => Press::Click,
        };
        self.last_click
            .set((if raw { Button::None } else { b }, now, press));
        SetCapture(h);
        self.mouse(b, press, self.place(l), m);
    }
    /// Remembers the link under the mouse, so that it is underlined.
    unsafe fn look_for_link(&self, (x, y): (i32, i32), shift: bool) {
        let term = self.term.borrow();
        let at = Pos {
            y: y + term.view,
            x,
        };
        let inside = (0..term.cols).contains(&x) && (0..term.rows).contains(&y);
        let new = if inside && !term.raw_mouse(shift) {
            term.link_at(at)
        } else {
            None
        };
        drop(term);
        self.hover_at.set(at);
        if *self.hover.borrow() != new {
            *self.hover.borrow_mut() = new;
            self.pointer();
            self.changed();
        }
    }
    unsafe fn open_link(&self, link: &str) {
        // The text comes from the server, so it must not start programs
        let safe = ["https://", "http://", "ftp://", "ftps://", "mailto:"];
        let lower = link.to_ascii_lowercase();
        if !safe.iter().any(|s| lower.starts_with(s)) {
            self.event(&format!(
                "The link {link} was not opened: only web and mail links are"
            ));
            return;
        }
        self.event(&format!("Opening {link}"));
        let link = wide(link);
        ShellExecuteW(
            self.h.get(),
            null(),
            link.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
    unsafe fn moved(&self, w: usize, l: isize) {
        let stamp = l ^ (w as isize) << 40;
        if self.last_move.replace(stamp) != stamp {
            self.show_pointer(true);
        }
        let mut m = Self::mods();
        (m.shift, m.ctrl) = (w & 4 != 0, w & 8 != 0);
        if self.bar_mouse(WM_MOUSEMOVE, w, l) {
            return self.pointer();
        }
        let held = match w {
            _ if w & 1 != 0 => Button::Left,
            _ if w & 16 != 0 => Button::Middle,
            _ if w & 2 != 0 => Button::Right,
            _ => Button::None,
        };
        if held != Button::None && GetCapture() == self.h.get() {
            self.mouse(held, Press::Drag, self.place(l), m);
        } else {
            let place = self.place(l);
            let seen = self.hover_at.get();
            if (seen.x, seen.y) != (place.0, place.1 + self.term.borrow().view)
                || self.hover.borrow().is_none()
            {
                self.look_for_link(place, m.shift);
            }
            self.mouse(Button::None, Press::Move, place, Mods::default());
        }
    }
    unsafe fn wheel(&self, w: usize, l: isize, horizontal: bool) {
        let mut at = POINT {
            x: low(l),
            y: high(l),
        };
        ScreenToClient(self.h.get(), &mut at);
        let l = (at.x & 0xffff) as isize | (at.y as isize) << 16;
        let mut m = Self::mods();
        (m.shift, m.ctrl) = (w & 4 != 0, w & 8 != 0);
        let mut total = self.wheel.get() + high(w as isize);
        while total.abs() >= WHEEL_DELTA as i32 {
            let up = total > 0;
            total -= WHEEL_DELTA as i32 * total.signum();
            if m.ctrl && !horizontal && !self.term.borrow().raw_mouse(m.shift) {
                let step = if up { 1 } else { -1 };
                if m.shift {
                    let o = &mut self.profile.borrow_mut().options;
                    o.opacity = (i32::from(o.opacity) + step * 5).clamp(10, 100) as u8;
                    self.changed();
                } else {
                    self.change_zoom(step);
                }
                continue;
            }
            let b = match (horizontal, up) {
                (false, true) => Button::WheelUp,
                (false, false) => Button::WheelDown,
                (true, true) => Button::WheelRight,
                (true, false) => Button::WheelLeft,
            };
            if self.term.borrow().raw_mouse(m.shift) {
                self.mouse(b, Press::Click, self.place(l), m);
            } else if !horizontal {
                let mut term = self.term.borrow_mut();
                let lines = (term.rows / 2).max(1);
                term.scroll_view(if up { -lines } else { lines });
                drop(term);
                self.changed();
            }
        }
        self.wheel.set(total);
    }

    // ------------------------------------------------------------- menus
    fn special_commands(&self) -> Vec<(&'static str, Option<Special>)> {
        use Special::*;
        let signals = [
            ("SIGINT (Interrupt)", "INT"),
            ("SIGTERM (Terminate)", "TERM"),
            ("SIGKILL (Kill)", "KILL"),
            ("SIGQUIT (Quit)", "QUIT"),
            ("SIGHUP (Hangup)", "HUP"),
        ];
        let more = ["ABRT", "ALRM", "FPE", "ILL", "PIPE", "SEGV", "USR1", "USR2"];
        let more_names = [
            "SIGABRT", "SIGALRM", "SIGFPE", "SIGILL", "SIGPIPE", "SIGSEGV", "SIGUSR1", "SIGUSR2",
        ];
        match self.profile.borrow().protocol {
            Protocol::Ssh => {
                let mut list = vec![
                    ("IGNORE message", Some(Ignore)),
                    ("Repeat key exchange", Some(Rekey)),
                    ("", None),
                ];
                list.extend(signals.map(|(text, name)| (text, Some(Signal(name)))));
                list.push(("", None));
                for (text, name) in more_names.into_iter().zip(more) {
                    list.push((text, Some(Signal(name))));
                }
                list
            }
            Protocol::Telnet => vec![
                ("Are You There", Some(Telnet(246))),
                ("Break", Some(Telnet(243))),
                ("Synch", Some(Telnet(242))),
                ("Erase Character", Some(Telnet(247))),
                ("Erase Line", Some(Telnet(248))),
                ("Go Ahead", Some(Telnet(249))),
                ("No Operation", Some(Telnet(241))),
                ("", None),
                ("Abort Process", Some(Telnet(238))),
                ("Abort Output", Some(Telnet(245))),
                ("Interrupt Process", Some(Telnet(244))),
                ("Suspend Process", Some(Telnet(237))),
                ("", None),
                ("End Of Record", Some(Telnet(239))),
                ("End Of File", Some(Telnet(236))),
            ],
            Protocol::Serial => vec![("Break", Some(Break))],
            _ => vec![],
        }
    }
    /// Rebuilds the system menu and the menu of the right button.
    unsafe fn menus(&self) {
        let h = self.h.get();
        GetSystemMenu(h, 1);
        let system = GetSystemMenu(h, 0);
        if !self.popup.get().is_null() {
            DestroyMenu(self.popup.get());
        }
        let popup = CreatePopupMenu();
        self.popup.set(popup);
        let add = |menu, id: usize, text: &str| {
            if text.is_empty() {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
            }
        };
        let submenu = |menu, sub: HMENU, text: &str| {
            AppendMenuW(menu, MF_POPUP, sub as usize, wide(text).as_ptr());
        };
        add(popup, COPY, "&Copy");
        add(popup, PASTE, "&Paste");
        self.saved_menu.set(CreatePopupMenu());
        let commands = if self.active() {
            self.special_commands()
        } else {
            vec![]
        };
        let help = help_file().is_some();
        self.specials.borrow_mut().clear();
        for menu in [system, popup] {
            add(menu, 0, "");
            if !commands.is_empty() {
                let special = CreatePopupMenu();
                let mut id = 0;
                for (text, command) in &commands {
                    add(special, SPECIAL + id * 16, text);
                    if let Some(command) = command {
                        if menu == system {
                            self.specials.borrow_mut().push(command.clone());
                        }
                        id += 1;
                    }
                }
                submenu(menu, special, "S&pecial Command");
                add(menu, 0, "");
            }
            add(menu, LOG, "&Event Log");
            add(menu, 0, "");
            add(menu, NEW, "Ne&w Session...");
            add(menu, DUPLICATE, "&Duplicate Session");
            // Both menus share this one, so only one of them may own it at a time
            if menu == system {
                submenu(menu, self.saved_menu.get(), "Sa&ved Sessions");
            } else {
                let copy = CreatePopupMenu();
                submenu(menu, copy, "Sa&ved Sessions");
                self.fill_saved(copy);
            }
            if !self.active() {
                add(menu, RESTART, "&Restart Session");
            }
            add(menu, SETTINGS, "Chan&ge Settings...");
            add(menu, 0, "");
            add(menu, COPY_ALL, "C&opy All to Clipboard");
            add(menu, CLEAR, "C&lear Scrollback");
            add(menu, RESET, "Rese&t Terminal");
            add(menu, 0, "");
            add(menu, FULL_SCREEN, "&Full Screen");
            add(menu, 0, "");
            if help {
                add(menu, HELP, "&Help");
            }
            add(menu, ABOUT, "&About RS-Putty");
        }
        self.saved_sessions();
        self.check_menus();
    }
    unsafe fn check_menus(&self) {
        let on = if self.full.get().is_some() {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        let fixed = self.profile.borrow().options.resize == 3;
        for menu in [GetSystemMenu(self.h.get(), 0), self.popup.get()] {
            CheckMenuItem(menu, FULL_SCREEN as u32, on);
            EnableMenuItem(
                menu,
                FULL_SCREEN as u32,
                if fixed { MF_GRAYED } else { MF_ENABLED },
            );
        }
    }
    unsafe fn fill_saved(&self, menu: HMENU) {
        while DeleteMenu(menu, 0, MF_BYPOSITION) != 0 {}
        let saved = self.saved.borrow();
        for (i, name) in saved.iter().enumerate() {
            let text = wide(&name.replace('&', "&&"));
            AppendMenuW(menu, MF_STRING, SAVED + i * 16, text.as_ptr());
        }
        if saved.is_empty() {
            AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                0,
                wide("(No sessions)").as_ptr(),
            );
        }
    }
    unsafe fn saved_sessions(&self) {
        let names: Vec<_> = load_sessions()
            .map(|list| list.into_keys().collect())
            .unwrap_or_default();
        let most = (SAVED_END - SAVED) / 16;
        *self.saved.borrow_mut() = names
            .into_iter()
            .filter(|n| n != crate::DEFAULT_SESSION)
            .take(most)
            .collect();
        self.fill_saved(self.saved_menu.get());
    }
    /// Returns whether the command was one of the window's.
    unsafe fn command(&self, id: usize, l: isize) -> bool {
        let h = self.h.get();
        let run = |result: Result<()>| {
            if let Err(e) = result {
                dialog::notify(h, "RS-Putty Error", &format!("{e:#}"), true);
            }
        };
        match id {
            LOG => self.show_events(),
            NEW => run(spawn(&[], None).map(drop)),
            DUPLICATE => {
                let p = self.profile.borrow().clone();
                run(launch_window(&p, &self.connect_to));
            }
            RESTART if !self.active() => {
                self.event("----- Session restarted -----");
                self.term.borrow_mut().reset(false);
                let title = self.profile.borrow().window_title();
                *self.title.borrow_mut() = title.clone();
                *self.icon.borrow_mut() = title;
                self.show_title();
                let p = self.profile.borrow().clone();
                *self.ldisc.borrow_mut() = Ldisc::new(p.protocol, &p.options);
                self.start();
            }
            SETTINGS => run(self.change_settings()),
            COPY_ALL => {
                self.term.borrow_mut().select_all();
                self.copy(true);
                self.term.borrow_mut().deselect();
                self.changed();
            }
            COPY => self.copy(true),
            PASTE => self.paste(if l == 0 { 2 } else { (l - 1) as u8 }),
            CLEAR => {
                self.term.borrow_mut().clear_scrollback();
                self.changed();
            }
            RESET => {
                self.term.borrow_mut().reset(true);
                let o = self.profile.borrow().options.clone();
                self.ldisc.borrow_mut().configure(&o);
                self.timers();
                self.changed();
            }
            FULL_SCREEN => self.full_screen(),
            HELP => help(h as isize),
            ABOUT => dialog::notify(h, "About RS-Putty", ABOUT_TEXT, false),
            SAVED..SAVED_END => {
                let name = self.saved.borrow().get((id - SAVED) / 16).cloned();
                if let Some(name) = name {
                    run(spawn(&["-load", &name], None).map(drop));
                }
            }
            SPECIAL..SAVED => {
                let command = self.specials.borrow().get((id - SPECIAL) / 16).cloned();
                if let Some(command) = command {
                    self.send(Input::Special(command));
                }
            }
            _ => return false,
        }
        true
    }
    unsafe fn show_title(&self) {
        let separate = self.profile.borrow().options.separate_titles;
        let text = if separate && IsIconic(self.h.get()) != 0 {
            self.icon.borrow().clone()
        } else {
            self.title.borrow().clone()
        };
        SetWindowTextW(self.h.get(), wide(&text).as_ptr());
    }
    fn show_events(&self) {
        let old = self.event_window.get();
        unsafe {
            if IsWindow(old) != 0 {
                SetForegroundWindow(old);
                return;
            }
        }
        let list = (LBS_HASSTRINGS | LBS_USETABSTOPS | LBS_EXTENDEDSEL | LBS_NOINTEGRALHEIGHT)
            as u32
            | WS_VSCROLL
            | WS_HSCROLL
            | WS_BORDER
            | WS_TABSTOP;
        let form = dialog::Form {
            title: "RS-Putty Event Log",
            size: [330, 170],
            items: vec![
                dialog::item("LISTBOX", "", EVENT_LIST, [6, 6, 318, 138], list),
                dialog::button("C&opy", EVENT_COPY, [6, 150, 50, 14]),
                dialog::button("&Close", IDOK, [274, 150, 50, 14]),
            ],
        };
        let h = dialog::create(self.h.get(), form, Box::new(Events));
        self.event_window.set(h);
        for line in &*self.events.borrow() {
            dialog::add(h, EVENT_LIST, LB_ADDSTRING, line);
        }
        dialog::send(h, EVENT_LIST, LB_SETHORIZONTALEXTENT, 2000, 0);
    }

    // ------------------------------------------------------------- settings
    fn change_settings(&self) -> Result<()> {
        if self.settings_open.get() {
            return Ok(());
        }
        let data = pack(&self.profile.borrow(), &self.connect_to)?;
        let active = if self.active() { "active" } else { "inactive" };
        let mut child = spawn(&["--rs-reconfig", active], Some(&data))?;
        self.settings_open.set(true);
        let h = self.h.get() as isize;
        std::thread::spawn(move || {
            let mut data = vec![];
            let read = child
                .stdout
                .take()
                .map(|mut out| out.read_to_end(&mut data));
            let _ = child.wait();
            let new = match read {
                Some(Ok(n)) if n > 0 => unpack(&data).ok(),
                _ => None,
            };
            unsafe {
                match new {
                    Some(p) => {
                        let p = Box::into_raw(Box::new(p));
                        PostMessageW(h as HWND, WM_SETTINGS, 0, p as isize);
                    }
                    None => {
                        PostMessageW(h as HWND, WM_UNCHANGED, 0, 0);
                    }
                }
            }
        });
        Ok(())
    }
    unsafe fn apply(&self, new: Profile) {
        let h = self.h.get();
        let old = self.profile.replace(new.clone());
        let (a, b) = (&old.options, &new.options);
        self.event("Configuration changed");
        self.term.borrow_mut().configure(b);
        self.ldisc.borrow_mut().configure(b);
        self.send(Input::Options(Box::new(b.clone())));
        if (a.log, &a.logfile) != (b.log, &b.logfile) && self.active() {
            let log = Log::open(&new, |name| logging::ask_existing(h, name));
            match log {
                Ok(log) => {
                    let kind = log.as_ref().map_or(0, |l| l.kind());
                    self.term.borrow_mut().log = (kind == logging::PRINTABLE).then(String::new);
                    if let Some(s) = &mut *self.session.borrow_mut() {
                        s.log = log;
                    }
                }
                Err(e) => dialog::notify(h, "RS-Putty Error", &format!("{e:#}"), true),
            }
        }
        if a.title != b.title && !b.title.is_empty() {
            *self.title.borrow_mut() = b.title.clone();
        }
        self.show_title();
        if self.full.get().is_none() {
            let mut style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            style &= !(WS_THICKFRAME | WS_MAXIMIZEBOX);
            SetWindowLongPtrW(h, GWL_STYLE, (style | frame_style(&new)) as isize);
        }
        let level = if b.on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        SetWindowPos(h, level, 0, 0, 0, 0, flags);
        self.frame_colour.set(None);
        if a.font_size != b.font_size {
            self.zoom.set(0);
        }
        let picked = self.canvas.borrow().picked;
        self.load_fonts(if b.resize == a.resize { picked } else { (0, 0) });
        if (a.cols, a.rows) != (b.cols, b.rows) && !self.zoomed() {
            self.term.borrow_mut().resize(b.cols, b.rows);
            self.tell_size();
        }
        if self.zoomed() || b.resize == 1 && b.resize == a.resize {
            self.sized();
        } else {
            self.fit();
        }
        self.menus();
        self.timers();
        self.changed();
    }

    // ------------------------------------------------------------- messages
    unsafe fn message(&self, msg: u32, w: usize, l: isize) -> Option<isize> {
        let h = self.h.get();
        match msg {
            WM_NET => self.network(),
            WM_SETTINGS => {
                self.settings_open.set(false);
                let p = Box::from_raw(l as *mut Profile);
                self.apply(*p);
            }
            WM_UNCHANGED => self.settings_open.set(false),
            WM_PAINT => self.paint(),
            WM_ERASEBKGND => return Some(1),
            WM_MOUSELEAVE => {
                self.bar_hot.set(false);
                *self.hover.borrow_mut() = None;
                self.changed();
            }
            WM_CLOSE => {
                self.show_pointer(true);
                let warn = self.profile.borrow().options.warn_close;
                let text = "Are you sure you want to close this session?";
                if !warn || !self.active() || dialog::confirm(h, "RS-Putty Exit Confirmation", text)
                {
                    DestroyWindow(h);
                }
            }
            WM_DESTROY => PostQuitMessage(0),
            WM_INITMENUPOPUP => {
                if w as HMENU == self.saved_menu.get() {
                    self.saved_sessions();
                }
                return None;
            }
            WM_COMMAND | WM_SYSCOMMAND => {
                let id = w & !15;
                if id < 0xf000 {
                    let l = if msg == WM_COMMAND { l } else { 0 };
                    if self.command(id, l) {
                        return Some(0);
                    }
                }
                if id == SC_MAXIMIZE as usize && self.full.get().is_some() {
                    self.full_screen();
                    return Some(0);
                }
                return None;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let vk = w as u16;
                if matches!(vk, VK_PROCESSKEY | VK_PACKET) {
                    if msg != WM_KEYDOWN {
                        return None;
                    }
                    let m = MSG {
                        hwnd: h,
                        message: msg,
                        wParam: w,
                        lParam: l,
                        ..Default::default()
                    };
                    TranslateMessage(&m);
                    return Some(0);
                }
                if vk == VK_CONTROL && self.hover.borrow().is_some() {
                    self.pointer();
                }
                let m = Self::mods();
                if msg == WM_KEYDOWN && m.ctrl && !m.alt && !m.shift {
                    let step = match vk {
                        VK_OEM_PLUS => Some(1),
                        VK_OEM_MINUS => Some(-1),
                        VK_0 => Some(0),
                        _ => None,
                    };
                    if let Some(step) = step {
                        self.change_zoom(step);
                        return Some(0);
                    }
                }
                match self.key(vk, l) {
                    Key::System => return None,
                    Key::Nothing => {}
                    Key::Bytes(bytes, source) => {
                        self.typed(&bytes, source);
                        self.show_pointer(false);
                    }
                }
            }
            WM_CHAR | WM_SYSCHAR | WM_IME_CHAR => self.unit(w as u16),
            WM_IME_COMPOSITION if l as u32 & GCS_RESULTSTR != 0 => {
                let ime = ImmGetContext(h);
                let bytes = ImmGetCompositionStringW(ime, GCS_RESULTSTR, null_mut(), 0).max(0);
                let mut buf = vec![0u16; bytes as usize / 2 + 1];
                let data = buf.as_mut_ptr().cast();
                ImmGetCompositionStringW(ime, GCS_RESULTSTR, data, bytes as u32);
                ImmReleaseContext(h, ime);
                self.text(&from_wide(&buf));
                return Some(1);
            }
            WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP
            | WM_RBUTTONUP => self.button(msg, w, l),
            WM_MOUSEMOVE => self.moved(w, l),
            WM_MOUSEWHEEL => self.wheel(w, l, false),
            WM_MOUSEHWHEEL => self.wheel(w, l, true),
            WM_SETCURSOR if l & 0xffff == HTCLIENT as isize => {
                self.pointer();
                return Some(1);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.focus.set(msg == WM_SETFOCUS);
                if self.term.borrow().focus_events {
                    let code = if msg == WM_SETFOCUS {
                        b"\x1b[I"
                    } else {
                        b"\x1b[O"
                    };
                    self.send(Input::Data(code.to_vec()));
                }
                if msg == WM_SETFOCUS {
                    self.flashing.set(false);
                    let canvas = self.canvas.borrow();
                    let size = (canvas.w, canvas.h);
                    drop(canvas);
                    CreateCaret(h, null_mut(), size.0, size.1);
                } else {
                    DestroyCaret();
                    self.show_pointer(true);
                }
                self.timers();
            }
            WM_TIMER => match w {
                TIMER_CURSOR => {
                    self.blink.set(!self.blink.get());
                    InvalidateRect(h, null(), 0);
                }
                TIMER_TEXT => {
                    self.text_hidden.set(!self.text_hidden.get());
                    InvalidateRect(h, null(), 0);
                }
                TIMER_BELL => {
                    KillTimer(h, TIMER_BELL);
                    self.flash.set(false);
                    InvalidateRect(h, null(), 0);
                }
                TIMER_BUSY => {
                    KillTimer(h, TIMER_BUSY);
                    InvalidateRect(h, null(), 0);
                }
                TIMER_RESTART => {
                    KillTimer(h, TIMER_RESTART);
                }
                _ => return None,
            },
            WM_ENTERSIZEMOVE => {
                self.sizing.set(true);
                return None;
            }
            WM_EXITSIZEMOVE => {
                self.sizing.set(false);
                let tip = self.tip.replace(null_mut());
                if !tip.is_null() {
                    DestroyWindow(tip);
                }
                self.tell_size();
                return None;
            }
            WM_SIZING => return Some(self.sizing(w as u32, &mut *(l as *mut RECT))),
            WM_SIZE => {
                self.term.borrow_mut().info.minimised = w as u32 == SIZE_MINIMIZED;
                if self.profile.borrow().options.separate_titles {
                    self.show_title();
                }
                self.sized();
            }
            WM_MOVE => self.term.borrow_mut().info.pos = (low(l), high(l)),
            WM_DPICHANGED => {
                self.dpi.set((w & 0xffff) as i32);
                self.load_fonts((0, 0));
                let r = &*(l as *const RECT);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE;
                SetWindowPos(h, null_mut(), r.left, r.top, 0, 0, flags);
                if self.zoomed() || self.scales() {
                    self.sized();
                } else {
                    self.fit();
                }
            }
            WM_DESTROYCLIPBOARD => {
                // Another program copied something: the selection is no longer the clipboard
                if !self.own_clipboard.get() && self.profile.borrow().options.auto_copy {
                    self.term.borrow_mut().deselect();
                    self.changed();
                }
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => {
                if theme::update() {
                    theme::window_frame(h);
                }
                self.frame_colour.set(None);
                self.canvas.borrow_mut().rows.clear();
                InvalidateRect(h, null(), 0);
                return None;
            }
            _ => return None,
        }
        Some(0)
    }
}

const EVENT_LIST: i32 = 1001;
const EVENT_COPY: i32 = 1002;
struct Events;
impl dialog::Handler for Events {
    fn command(&self, h: HWND, id: i32, _: u32) {
        match id {
            IDOK | IDCANCEL => dialog::close(h, 0),
            EVENT_COPY => {
                let count = dialog::send(h, EVENT_LIST, LB_GETCOUNT, 0, 0) as usize;
                let chosen = |i: usize| dialog::send(h, EVENT_LIST, LB_GETSEL, i, 0) > 0;
                let any = (0..count).any(chosen);
                let mut text = String::new();
                for i in (0..count).filter(|i| !any || chosen(*i)) {
                    let n = dialog::send(h, EVENT_LIST, LB_GETTEXTLEN, i, 0).max(0);
                    let mut buf = vec![0u16; n as usize + 1];
                    dialog::send(h, EVENT_LIST, LB_GETTEXT, i, buf.as_mut_ptr() as isize);
                    text += &from_wide(&buf);
                    text += "\r\n";
                }
                unsafe { set_clipboard(h, &text, None) };
            }
            _ => {}
        }
    }
}

const ABOUT_TEXT: &str = concat!(
    "RS-Putty ",
    env!("CARGO_PKG_VERSION"),
    "\r\nIndependent SSH, Telnet, Rlogin, SUPDUP, raw TCP and serial client for Windows, \
     written in Rust.\r\n\r\nNot affiliated with the PuTTY project. The configuration layout and \
     the behaviour of the terminal are based on PuTTY.\r\nCopyright 1997-2025 Simon Tatham and \
     contributors.\r\nSee LICENCE-PuTTY.txt."
);
pub fn about(h: isize) {
    dialog::notify(h as HWND, "About RS-Putty", ABOUT_TEXT, false);
}
/// Opens the manual of PuTTY if it is next to the program.
pub fn help(h: isize) {
    let Some(path) = help_file() else {
        return;
    };
    let path = wide(&path.to_string_lossy());
    // SAFETY: the strings live during the call.
    unsafe {
        ShellExecuteW(
            h as HWND,
            null(),
            path.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
}
fn help_file() -> Option<std::path::PathBuf> {
    let path = std::env::current_exe().ok()?.with_file_name("putty.chm");
    path.is_file().then_some(path)
}
/// Position of a line drawing character in the fonts of the X Window System.
fn frame_style(p: &Profile) -> u32 {
    let mut style = 0;
    if p.options.resize != 3 {
        style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
    }
    style
}

/// The selection as formatted text, with its colours.
fn rtf(term: &Terminal, lines: &[(Vec<Char>, bool)]) -> String {
    let o = term.options();
    let mut colours: Vec<[u8; 3]> = vec![];
    let mut index = |c: [u8; 3]| match colours.iter().position(|x| *x == c) {
        Some(n) => n + 1,
        None => {
            colours.push(c);
            colours.len()
        }
    };
    let mut body = String::new();
    let mut last = None;
    for (i, (cells, wraps)) in lines.iter().enumerate() {
        for cell in cells.iter().filter(|c| c.c != terminal::WIDE) {
            let (mut fg, mut bg) = (cell.fg, cell.bg);
            if cell.flags & terminal::REVERSE != 0 {
                (fg, bg) = (bg, fg);
            }
            let bold = cell.flags & terminal::BOLD != 0;
            if bold && o.bold != 0 {
                fg = match fg {
                    0..=15 => fg | 8,
                    256..=259 => fg | 1,
                    _ => fg,
                };
            }
            let look = (
                index(term.colour(fg)),
                index(term.colour(bg)),
                bold && o.bold != 1,
                cell.flags & terminal::UNDERLINE != 0,
                cell.flags & terminal::STRIKE != 0,
            );
            if last != Some(look) {
                let on = |b: bool, name: &str| format!("\\{name}{}", if b { "" } else { "0" });
                body += &format!(
                    "\\cf{}\\highlight{}\\cb{}{}{}{} ",
                    look.0,
                    look.1,
                    look.1,
                    on(look.2, "b"),
                    if look.3 { "\\ul" } else { "\\ulnone" },
                    on(look.4, "strike"),
                );
                last = Some(look);
            }
            let marks = cell.marks.as_deref().map_or("", |m| m.as_str());
            for c in std::iter::once(cell.c).chain(marks.chars()) {
                match c {
                    '\\' | '{' | '}' => body.extend(['\\', c]),
                    ' '..='~' => body.push(c),
                    _ => {
                        for unit in c.encode_utf16(&mut [0; 2]) {
                            body += &format!("\\u{}?", *unit as i16);
                        }
                    }
                }
            }
        }
        if !wraps && i + 1 < lines.len() {
            body += "\\par\r\n";
            // Some programs join a control word with the text that follows
            last = None;
        }
    }
    let table: String = colours
        .iter()
        .map(|[r, g, b]| format!("\\red{r}\\green{g}\\blue{b};"))
        .collect();
    format!(
        "{{\\rtf1\\ansi\\deff0{{\\fonttbl\\f0\\fmodern {};}}{{\\colortbl ;{table}}}\\f0\\fs{} {body}}}",
        o.font,
        o.font_size * 2
    )
}
unsafe fn set_clipboard(h: HWND, text: &str, rtf: Option<&str>) {
    // Another program may hold the clipboard for a moment
    if !(0..10).any(|_| {
        let open = OpenClipboard(h) != 0;
        if !open {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        open
    }) {
        return;
    }
    EmptyClipboard();
    let put = |format: u32, data: &[u8]| {
        let memory = GlobalAlloc(GMEM_MOVEABLE, data.len());
        let p = GlobalLock(memory);
        if p.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast(), data.len());
        GlobalUnlock(memory);
        if SetClipboardData(format, memory).is_null() {
            GlobalFree(memory);
        }
    };
    let units = wide(text);
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    put(13, &bytes);
    if let Some(rtf) = rtf {
        let format = RegisterClipboardFormatW(wide("Rich Text Format").as_ptr());
        put(format, &[rtf.as_bytes(), b"\0"].concat());
    }
    CloseClipboard();
}
unsafe fn get_clipboard(h: HWND) -> String {
    let mut out = String::new();
    if OpenClipboard(h) == 0 {
        return out;
    }
    let data = GetClipboardData(13);
    if !data.is_null() {
        let p = GlobalLock(data) as *const u16;
        if !p.is_null() {
            let units = std::slice::from_raw_parts(p, GlobalSize(data) / 2);
            out = from_wide(units);
            GlobalUnlock(data);
        }
    }
    CloseClipboard();
    out
}
/// Sends bytes to a printer without changing them.
unsafe fn print(name: &str, data: &[u8]) -> Result<()> {
    use windows_sys::Win32::Graphics::Printing::*;
    let mut printer = PRINTER_HANDLE::default();
    let check = |ok: bool| {
        ensure!(ok, std::io::Error::last_os_error());
        Ok(())
    };
    check(OpenPrinterW(wide(name).as_ptr(), &mut printer, null()) != 0)?;
    let (mut title, mut kind) = (wide("RS-Putty remote printer output"), wide("RAW"));
    let info = DOC_INFO_1W {
        pDocName: title.as_mut_ptr(),
        pOutputFile: null_mut(),
        pDatatype: kind.as_mut_ptr(),
    };
    let result = (|| {
        check(StartDocPrinterW(printer, 1, &info) != 0)?;
        StartPagePrinter(printer);
        let mut written = 0;
        check(
            WritePrinter(
                printer,
                data.as_ptr().cast(),
                data.len() as u32,
                &mut written,
            ) != 0,
        )?;
        EndPagePrinter(printer);
        EndDocPrinter(printer);
        Ok(())
    })();
    ClosePrinter(printer);
    result
}
/// Names of the installed printers.
pub fn printers() -> Vec<String> {
    use windows_sys::Win32::Graphics::Printing::*;
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let (mut size, mut count) = (0, 0);
    unsafe {
        EnumPrintersW(flags, null(), 4, null_mut(), 0, &mut size, &mut count);
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let data = buf.as_mut_ptr().cast();
        if EnumPrintersW(flags, null(), 4, data, size, &mut size, &mut count) == 0 {
            return vec![];
        }
        let list =
            std::slice::from_raw_parts(buf.as_ptr() as *const PRINTER_INFO_4W, count as usize);
        list.iter()
            .map(|p| {
                let mut n = 0;
                while *p.pPrinterName.add(n) != 0 {
                    n += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(p.pPrinterName, n))
            })
            .collect()
    }
}

// ----------------------------------------------------------------- processes
/// A session on its way to another process.
pub fn pack(p: &Profile, connect_to: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(p, connect_to))?)
}
pub fn unpack(data: &[u8]) -> Result<Profile> {
    let (mut p, connect_to): (Profile, String) = serde_json::from_slice(data)?;
    p.connect_to = connect_to;
    Ok(p)
}
/// Starts rs-putty again. The data goes through its standard input.
fn spawn(args: &[&str], data: Option<&[u8]>) -> Result<std::process::Child> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe()?.with_file_name("rs-putty.exe");
    let mut command = Command::new(exe);
    command.args(args);
    if let Some(dark) = theme::requested() {
        command.arg(if dark { "--dark" } else { "--light" });
    }
    if data.is_some() {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
    }
    let mut child = command.spawn().context("Could not start rs-putty.exe")?;
    if let Some(data) = data
        && let Some(mut pipe) = child.stdin.take()
    {
        pipe.write_all(data)?;
    }
    Ok(child)
}
/// Opens a session in a window of its own process.
pub fn launch_window(p: &Profile, connect_to: &str) -> Result<()> {
    spawn(&["--rs-session"], Some(&pack(p, connect_to)?)).map(drop)
}
/// The session that another process sent through the standard input.
pub fn receive() -> Result<Profile> {
    let mut data = vec![];
    std::io::stdin().read_to_end(&mut data)?;
    unpack(&data)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    let window = WINDOW.get().filter(|x| x.h.get() == h);
    window
        .and_then(|x| x.message(msg, w, l))
        .unwrap_or_else(|| DefWindowProcW(h, msg, w, l))
}
/// Shows the session and runs until its window closes.
pub fn run(p: Profile) -> Result<()> {
    let mut test = p.clone();
    test.split_host();
    test.validate()?;
    // A slow first use of this folder must not happen while menus are open
    config_dir()?;
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        theme::update();
        let instance = GetModuleHandleW(null());
        let name = wide("rs-putty");
        let mut icon = LoadIconW(instance, 32512 as *const u16);
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: icon,
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        ensure!(RegisterClassW(&class) != 0, std::io::Error::last_os_error());
        // Only what is drawn here appears, so the background can be transparent
        let mut ex = WS_EX_NOREDIRECTIONBITMAP;
        if p.options.on_top {
            ex |= WS_EX_TOPMOST;
        }
        let window: &'static Window = Box::leak(Box::new(Window::new(p.clone())?));
        let h = CreateWindowExW(
            ex,
            name.as_ptr(),
            wide(&p.window_title()).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | frame_style(&p),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            400,
            300,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        ensure!(!h.is_null(), std::io::Error::last_os_error());
        window.h.set(h);
        window.dpi.set(GetDpiForWindow(h).max(96) as i32);
        theme::window_frame(h);
        window.load_fonts((0, 0));
        if p.options.resize == 1 {
            // The first size comes from the font, so do not derive the font from it yet
            window.profile.borrow_mut().options.resize = 0;
        }
        WINDOW.set(Some(window));
        window.fit();
        window.profile.borrow_mut().options.resize = p.options.resize;
        window.menus();
        ShowWindow(h, SW_SHOWDEFAULT);
        SetForegroundWindow(h);
        UpdateWindow(h);
        window.start();
        let _ = GetCurrentThreadId();
        let mut m = MSG::default();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            let events = window.event_window.get();
            if !events.is_null() && IsDialogMessageW(events, &m) != 0 {
                continue;
            }
            DispatchMessageW(&m);
        }
        // Dropping the session closes the connection. Give it a moment to say goodbye
        let session = window.session.borrow_mut().take();
        if let Some(Session { to, from, .. }) = session {
            drop(to);
            *window.prompt.borrow_mut() = None;
            let end = Instant::now() + std::time::Duration::from_millis(500);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match from.recv_timeout(left) {
                    Ok(Net::Closed(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatted_text() {
        let mut t = Terminal::new(&Default::default(), 20, 2);
        t.feed("a\x1b[1;31mb{\x1b[0mñ".as_bytes());
        t.select_all();
        let text = rtf(&t, &t.selection());
        assert!(text.contains("\\red231\\green72\\blue86;"), "{text}");
        assert!(text.contains("b\\{"), "{text}");
        assert!(text.contains("\\u241?"), "{text}");
    }
}
