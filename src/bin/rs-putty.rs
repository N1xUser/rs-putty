#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
use anyhow::{Context, Result, bail, ensure};
use rs_putty::{
    DEFAULT_SESSION as DEFAULT, Options, Profile, Protocol, Sessions, charset,
    cmdline::{Cmdline, Tool},
    config_dir, console, dialog, from_wide, load_sessions, save_sessions,
    ssh::{self, Authority, Tunnel},
    terminal, theme, window,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io::Write,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{Dialogs::*, *},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW},
        WindowsAndMessaging::*,
    },
};

const TREE: usize = 1008;
const OPEN: usize = 1009;
const CANCEL: usize = 2;
const ABOUT: usize = 1010;
const LINK: usize = 1011;
const REPO: &str = "https://github.com/N1xUser/rs-putty";
const HOST: usize = 44;
const PORT: usize = 46;
const NAME: usize = 56;
const LIST: usize = 58;
const SWITCH: u32 = WM_APP + 7;
const FINISHED: u32 = WM_APP + 8;
const THEME: u32 = WM_APP + 9;
const SS_CENTER: u32 = 1;
const SS_OWNERDRAW: u32 = 13;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn read(h: HWND) -> String {
    let mut buf = vec![0; GetWindowTextLengthW(h) as usize + 1];
    let len = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..len as usize])
}
fn error(h: HWND, s: &str) {
    dialog::notify(h, "RS-Putty", s, true);
}
#[derive(Deserialize)]
struct Panel {
    name: String,
    title: String,
    parent: Option<usize>,
    controls: Vec<Widget>,
}
#[derive(Deserialize)]
struct Widget {
    id: usize,
    kind: String,
    style: u32,
    rect: [i32; 4],
    text: String,
    value: isize,
    #[serde(default)]
    items: Vec<String>,
    #[serde(default)]
    active: bool,
    /// Option behind the control. Those that start with `@` belong to the session.
    #[serde(default)]
    key: Option<String>,
    /// Value of the option while this radio button is chosen.
    #[serde(default)]
    pick: u8,
}
impl Widget {
    fn button(&self, kind: i32) -> bool {
        self.kind == "Button" && self.style & 15 == kind as u32
    }
}
/// Why the window is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Open,
    /// Settings of a session that is running, or that ended in its window.
    Change {
        active: bool,
    },
}
const NO_PRINTER: &str = "None (printing disabled)";
const PROTOCOLS: [Protocol; 4] = [
    Protocol::Telnet,
    Protocol::Rlogin,
    Protocol::Supdup,
    Protocol::Raw,
];
struct Ui {
    h: HWND,
    tree: HWND,
    title: HWND,
    font: HFONT,
    dpi: i32,
    panels: Vec<Panel>,
    items: Vec<HTREEITEM>,
    controls: BTreeMap<usize, HWND>,
    page: usize,
    profiles: Sessions,
    profile: Profile,
    purpose: Purpose,
    /// Session that was loaded last, which can be saved again without asking.
    loaded: String,
    name: String,
    serial: String,
    baud: String,
    host: String,
    port: String,
    active: bool,
}
thread_local! {static UI:RefCell<Option<Ui>>=const{RefCell::new(None)};}
impl Ui {
    unsafe fn new(h: HWND, profile: Option<Profile>, purpose: Purpose) -> Result<Self> {
        let profiles = load_sessions()?;
        let mut ui = Self {
            h,
            tree: null_mut(),
            title: null_mut(),
            font: null_mut(),
            dpi: GetDpiForWindow(h) as i32,
            panels: serde_json::from_str(include_str!("../panels.json"))?,
            items: vec![],
            controls: BTreeMap::new(),
            page: 0,
            profile: profile.unwrap_or_else(|| profiles[DEFAULT].clone()),
            profiles,
            purpose,
            loaded: String::new(),
            name: String::new(),
            serial: "COM1".into(),
            baud: "9600".into(),
            host: String::new(),
            port: "22".into(),
            active: false,
        };
        ui.font = CreateFontW(
            -ui.px(11),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            DEFAULT_QUALITY.into(),
            0,
            wide("Microsoft Sans Serif").as_ptr(),
        );
        ui.create(
            OPEN,
            "Button",
            if purpose == Purpose::Open {
                "&Open"
            } else {
                "&Apply"
            },
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            0,
            [270, 382, 83, 23],
        )?;
        ui.create(
            CANCEL,
            "Button",
            "&Cancel",
            WS_TABSTOP,
            0,
            [357, 382, 84, 23],
        )?;
        ui.create(ABOUT, "Button", "&About", WS_TABSTOP, 0, [9, 382, 75, 23])?;
        ui.create(
            1012,
            "Static",
            "Download only from:",
            SS_CENTER,
            0,
            [87, 380, 180, 13],
        )?;
        ui.create(
            LINK,
            "Button",
            REPO,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            [88, 393, 178, 15],
        )?;
        ui.create(1007, "Static", "Cate&gory:", 0, 0, [5, 5, 142, 16])?;
        ui.tree = ui.create(
            TREE,
            "SysTreeView32",
            "",
            WS_TABSTOP
                | TVS_HASBUTTONS
                | TVS_HASLINES
                | TVS_LINESATROOT
                | TVS_SHOWSELALWAYS
                | TVS_DISABLEDRAGDROP,
            WS_EX_CLIENTEDGE,
            [5, 21, 142, 356],
        )?;
        ui.title = ui.create(1041, "Static", "", SS_OWNERDRAW, 0, [155, 21, 287, 20])?;
        SendMessageW(ui.tree, TVM_SETITEMHEIGHT, ui.px(16) as usize, 0);
        for (i, panel) in ui.panels.iter().enumerate() {
            if ui.hidden(i) {
                ui.items.push(0);
                continue;
            }
            let mut name = wide(&panel.name);
            let item = TVINSERTSTRUCTW {
                hParent: panel.parent.map_or(TVI_ROOT, |n| ui.items[n]),
                hInsertAfter: TVI_LAST,
                Anonymous: TVINSERTSTRUCTW_0 {
                    item: TVITEMW {
                        mask: TVIF_TEXT | TVIF_PARAM,
                        pszText: name.as_mut_ptr(),
                        lParam: i as isize,
                        ..Default::default()
                    },
                },
            };
            let inserted = SendMessageW(ui.tree, TVM_INSERTITEMW, 0, &item as *const _ as isize);
            ensure!(inserted != 0, "Could not initialise the configuration tree");
            ui.items.push(inserted);
        }
        for idx in [0, 2, 6, 13] {
            SendMessageW(ui.tree, TVM_EXPAND, TVE_EXPAND as usize, ui.items[idx]);
        }
        SendMessageW(ui.tree, TVM_SELECTITEM, TVGN_CARET as usize, ui.items[0]);
        SendMessageW(
            ui.tree,
            TVM_SELECTITEM,
            TVGN_FIRSTVISIBLE as usize,
            ui.items[0],
        );
        ui.spread();
        ui.show_page(0)?;
        Ok(ui)
    }
    /// Panels without anything that can change at this moment.
    fn hidden(&self, page: usize) -> bool {
        let Purpose::Change { active } = self.purpose else {
            return false;
        };
        match page {
            16 => self.profile.protocol != Protocol::Ssh,
            // Forwarded ports are the only SSH settings that apply to an open connection
            17..=27 => self.profile.protocol != Protocol::Ssh || active && page != 25,
            28 => self.profile.protocol != Protocol::Serial || active,
            29 => self.profile.protocol != Protocol::Telnet || active,
            30 => self.profile.protocol != Protocol::Rlogin || active,
            31 => self.profile.protocol != Protocol::Supdup || active,
            14 | 15 => active,
            _ => false,
        }
    }
    /// Controls that keep their value during a session.
    fn locked(&self, page: usize, id: usize) -> bool {
        let Purpose::Change { active } = self.purpose else {
            return false;
        };
        match page {
            0 => matches!(id, HOST | PORT | 49..=53 | 59 | 61),
            13 => active && (id != 44 || self.profile.protocol == Protocol::Ssh),
            16 => active,
            28 => id == 44,
            _ => false,
        }
    }
    fn px(&self, x: i32) -> i32 {
        (x * self.dpi + 48) / 96
    }
    unsafe fn create(
        &self,
        id: usize,
        kind: &str,
        text: &str,
        style: u32,
        ex: u32,
        r: [i32; 4],
    ) -> Result<HWND> {
        let [x, y, w, h] = r.map(|n| self.px(n));
        let ctl = CreateWindowExW(
            ex,
            wide(kind).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            self.h,
            id as HMENU,
            null_mut(),
            null(),
        );
        if ctl.is_null() {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("Could not create {kind}"));
        }
        SendMessageW(ctl, WM_SETFONT, self.font as usize, 1);
        if theme::dark() {
            theme::style(ctl);
        }
        if style & WS_TABSTOP != 0 {
            SetWindowSubclass(ctl, Some(child), 1, id);
        }
        Ok(ctl)
    }
    unsafe fn show_page(&mut self, page: usize) -> Result<()> {
        for (_, c) in std::mem::take(&mut self.controls) {
            DestroyWindow(c);
        }
        self.page = page;
        let panel = &self.panels[page];
        SetWindowTextW(self.title, wide(&panel.title).as_ptr());
        // Radio buttons with consecutive numbers exclude each other
        let mut last_radio = 0;
        for widget in &panel.controls {
            let mut style = widget.style;
            let mut ex = 0;
            let mut r = widget.rect;
            let radio = widget.button(BS_AUTORADIOBUTTON);
            let group = widget.button(BS_GROUPBOX);
            let disabled = (!widget.active || self.locked(page, widget.id))
                && widget.kind != "Static"
                && !group;
            if !radio || last_radio + 1 != widget.id {
                style |= WS_GROUP;
            }
            last_radio = if radio { widget.id } else { 0 };
            if !disabled && !group && widget.kind != "Static" {
                style |= WS_TABSTOP;
            }
            if disabled {
                style |= WS_DISABLED;
            }
            match widget.kind.as_str() {
                "Edit" => ex = WS_EX_CLIENTEDGE,
                "ListBox" => {
                    ex = WS_EX_CLIENTEDGE;
                    style |= WS_VSCROLL | LBS_NOINTEGRALHEIGHT as u32;
                }
                "Static" => style = WS_GROUP,
                "ComboBox" => {
                    style |= WS_VSCROLL;
                    r[3] = 180;
                }
                _ => {}
            }
            let text = widget
                .text
                .replace("%USERNAME%", &std::env::var("USERNAME").unwrap_or_default());
            let c = self.create(widget.id + 1000, &widget.kind, &text, style, ex, r)?;
            self.controls.insert(widget.id, c);
            if widget.kind == "Button" && widget.value == 1 {
                SendMessageW(c, BM_SETCHECK, 1, 0);
            }
            if widget.kind == "ComboBox" || widget.kind == "ListBox" {
                for s in &widget.items {
                    SendMessageW(
                        c,
                        if widget.kind == "ComboBox" {
                            CB_ADDSTRING
                        } else {
                            LB_ADDSTRING
                        },
                        0,
                        wide(s).as_ptr() as isize,
                    );
                }
                if widget.kind == "ComboBox" {
                    SendMessageW(c, CB_SETCURSEL, widget.value as usize, 0);
                }
            }
        }
        self.refresh()?;
        self.redraw();
        Ok(())
    }
    /// Paints the whole window at once.
    unsafe fn redraw(&self) {
        RedrawWindow(
            self.h,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
    }
    fn ctl(&self, id: usize) -> HWND {
        self.controls.get(&id).copied().unwrap_or(null_mut())
    }
    unsafe fn get(&self, id: usize) -> String {
        read(self.ctl(id)).trim().to_string()
    }
    unsafe fn send(&self, id: usize, msg: u32, w: usize, l: isize) -> isize {
        SendMessageW(self.ctl(id), msg, w, l)
    }
    /// Fills a list box and keeps the selection where possible.
    unsafe fn fill(&self, id: usize, lines: impl IntoIterator<Item = String>) {
        let old = self.send(id, LB_GETCURSEL, 0, 0);
        self.send(id, LB_RESETCONTENT, 0, 0);
        for line in lines {
            self.send(id, LB_ADDSTRING, 0, wide(&line).as_ptr() as isize);
        }
        self.send(id, LB_SETCURSEL, old as usize, 0);
    }
    unsafe fn chosen(&self, id: usize) -> Option<usize> {
        usize::try_from(self.send(id, LB_GETCURSEL, 0, 0)).ok()
    }
    unsafe fn set(&self, id: usize, value: &str) {
        SetWindowTextW(self.ctl(id), wide(value).as_ptr());
    }
    unsafe fn check(&self, id: usize, value: bool) {
        SendMessageW(self.ctl(id), BM_SETCHECK, value as usize, 0);
    }
    unsafe fn checked(&self, id: usize) -> bool {
        SendMessageW(self.ctl(id), BM_GETCHECK, 0, 0) == 1
    }
    unsafe fn choice(&self, id: usize) -> u8 {
        SendMessageW(self.ctl(id), CB_GETCURSEL, 0, 0).max(0) as u8
    }
    unsafe fn select(&self, id: usize, value: u8) {
        SendMessageW(self.ctl(id), CB_SETCURSEL, value as usize, 0);
    }
    unsafe fn radio(&self, start: usize, end: usize, value: u8) {
        for id in start..=end {
            self.check(id, id == start + value as usize)
        }
    }
    unsafe fn selected(&self, start: usize, end: usize) -> u8 {
        (start..=end).position(|id| self.checked(id)).unwrap_or(0) as u8
    }
    unsafe fn destination(&self) {
        let serial = self.profile.protocol == Protocol::Serial;
        self.set(
            43,
            if serial {
                "Serial &line"
            } else {
                "Host &Name (or IP address)"
            },
        );
        self.set(45, if serial { "S&peed" } else { "&Port" });
        self.set(HOST, if serial { &self.serial } else { &self.host });
        self.set(PORT, if serial { &self.baud } else { &self.port });
        self.radio(
            49,
            51,
            match self.profile.protocol {
                Protocol::Ssh => 0,
                Protocol::Serial => 1,
                _ => 2,
            },
        );
        if let Some(i) = PROTOCOLS.iter().position(|p| *p == self.profile.protocol) {
            self.select(53, i as u8);
        }
    }
    unsafe fn list(&self) {
        let list = self.ctl(LIST);
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        for name in std::iter::once(DEFAULT).chain(
            self.profiles
                .keys()
                .map(String::as_str)
                .filter(|n| *n != DEFAULT),
        ) {
            SendMessageW(list, LB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
    }
    /// Current value of the option behind a control.
    fn value(&self, options: &Value, key: &str) -> Value {
        match key {
            "@user" => self.profile.user.clone().into(),
            "@key" => self.profile.key.clone().into(),
            "@agent" => self.profile.agent.into(),
            key => options[key].clone(),
        }
    }
    unsafe fn refresh(&self) -> Result<()> {
        let o = &self.profile.options;
        let options = serde_json::to_value(o)?;
        for widget in &self.panels[self.page].controls {
            let Some(key) = &widget.key else {
                continue;
            };
            let value = self.value(&options, key);
            if widget.button(BS_AUTORADIOBUTTON) {
                let now = value
                    .as_u64()
                    .unwrap_or(value.as_bool().unwrap_or(false) as u64);
                self.check(widget.id, now == u64::from(widget.pick));
            } else if widget.kind == "Button" {
                self.check(widget.id, value.as_bool().unwrap_or(false));
            } else if let Some(text) = value.as_str() {
                self.set(widget.id, text);
            } else if widget.kind == "ComboBox" {
                self.select(widget.id, value.as_u64().unwrap_or(0) as u8);
            } else {
                self.set(widget.id, &value.to_string());
            }
        }
        match self.page {
            0 => {
                self.destination();
                self.set(NAME, &self.name);
                self.list();
            }
            2 => {
                for name in std::iter::once(NO_PRINTER.to_string()).chain(window::printers()) {
                    self.send(62, CB_ADDSTRING, 0, wide(&name).as_ptr() as isize);
                }
                self.set(
                    62,
                    if o.printer.is_empty() {
                        NO_PRINTER
                    } else {
                        &o.printer
                    },
                );
            }
            7 => self.show_font(),
            9 => {
                self.send(44, CB_RESETCONTENT, 0, 0);
                for name in charset::names() {
                    self.send(44, CB_ADDSTRING, 0, wide(&name).as_ptr() as isize);
                }
                self.set(44, &o.charset);
            }
            11 => self.show_classes(),
            14 => self.show_env(),
            16 => self.check(49, true),
            17..=19 => self.show_order(),
            23 => {
                let stops = [90];
                self.send(47, LB_SETTABSTOPS, 1, stops.as_ptr() as isize);
                self.show_modes();
                self.check(50, true);
            }
            24 => self.check(47, true),
            25 => {
                self.show_tunnels();
                self.check(55, true);
                self.check(59, true);
            }
            32 => {
                for (name, _) in terminal::SCHEMES {
                    self.send(55, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                }
                let now = terminal::SCHEMES
                    .iter()
                    .position(|s| s.1[..] == o.palette[..]);
                self.send(55, CB_SETCURSEL, now.unwrap_or(usize::MAX), 0);
            }
            28 => {
                self.set(44, &self.serial);
                self.set(47, &self.baud);
            }
            _ => {}
        }
        if self.page == 18 {
            self.fill(51, o.accept_keys.iter().cloned());
        }
        Ok(())
    }
    /// Copies the controls of this panel to the session.
    unsafe fn capture(&mut self) -> Result<()> {
        let mut options = serde_json::to_value(&self.profile.options)?;
        let (mut user, mut key_file, mut agent) = (None, None, None);
        let widgets = &self.panels[self.page].controls;
        for (i, widget) in widgets.iter().enumerate() {
            let Some(key) = &widget.key else {
                continue;
            };
            let new: Value = if widget.button(BS_AUTORADIOBUTTON) {
                if !self.checked(widget.id) {
                    continue;
                }
                match self.value(&options, key) {
                    Value::Bool(_) => (widget.pick != 0).into(),
                    _ => widget.pick.into(),
                }
            } else if widget.kind == "Button" {
                self.checked(widget.id).into()
            } else if self.value(&options, key).is_string() {
                read(self.ctl(widget.id)).into()
            } else if widget.kind == "ComboBox" {
                self.choice(widget.id).into()
            } else {
                let label = widgets[..i].iter().rfind(|w| w.kind == "Static");
                let label = label.map_or("", |w| &w.text).replace('&', "");
                let text = self.get(widget.id);
                let number: u32 = text
                    .parse()
                    .ok()
                    .with_context(|| format!("\"{text}\" is not a valid number for:\n{label}"))?;
                number.into()
            };
            match key.as_str() {
                "@user" => user = new.as_str().map(|s| s.trim().to_string()),
                "@key" => key_file = new.as_str().map(|s| s.trim().to_string()),
                "@agent" => agent = new.as_bool(),
                key => options[key] = new,
            }
        }
        let mut o: Options =
            serde_json::from_value(options).context("One of the numbers is too large")?;
        match self.page {
            0 => {
                self.name = self.get(NAME);
                if self.profile.protocol == Protocol::Serial {
                    self.serial = self.get(HOST);
                    self.baud = self.get(PORT);
                } else {
                    self.host = self.get(HOST);
                    self.port = self.get(PORT);
                }
            }
            2 => {
                o.printer = self.get(62);
                if o.printer == NO_PRINTER {
                    o.printer.clear();
                }
            }
            6 => ensure!(
                (1..=1000).contains(&o.cols) && (1..=1000).contains(&o.rows),
                "The window needs between 1 and 1000 rows and columns."
            ),
            32 => ensure!(
                (10..=100).contains(&o.opacity),
                "Enter an opacity between 10 and 100."
            ),
            13 => ensure!(
                o.keepalive <= 86400,
                "Enter a keepalive interval between 0 and 86400 seconds."
            ),
            28 => {
                self.serial = self.get(44);
                self.baud = self.get(47);
                ensure!((5..=8).contains(&o.data_bits), "Data bits must be 5 to 8");
                ensure!(
                    matches!(o.stop_bits.trim(), "1" | "1.5" | "2"),
                    "Stop bits must be 1, 1.5 or 2"
                );
            }
            _ => {}
        }
        if let Some(user) = user {
            self.profile.user = user;
        }
        if let Some(key) = key_file {
            self.profile.key = key;
        }
        if let Some(agent) = agent {
            self.profile.agent = agent;
        }
        self.profile.options = o;
        Ok(())
    }
    unsafe fn show_font(&self) {
        let o = &self.profile.options;
        let bold = if o.font_bold { "Bold, " } else { "" };
        self.set(
            50,
            &format!("Font: {}, {bold}{}-point", o.font, o.font_size),
        );
    }
    unsafe fn show_classes(&self) {
        let first = self.send(44, LB_GETTOPINDEX, 0, 0);
        let class = |i: usize| self.profile.options.classes.get(i).copied().unwrap_or(0);
        self.fill(
            44,
            (0..128usize).map(|i| {
                let shown = if (33..127).contains(&i) {
                    i as u8 as char
                } else {
                    ' '
                };
                format!("{i}\t(0x{i:02X})\t{shown}\t{}", class(i))
            }),
        );
        self.send(44, LB_SETTOPINDEX, first as usize, 0);
    }
    unsafe fn show_modes(&self) {
        self.fill(
            47,
            ssh::MODES.iter().map(|(name, _, _)| {
                let saved = self
                    .profile
                    .options
                    .modes
                    .get(*name)
                    .map_or("A", String::as_str);
                let shown = match saved.split_at_checked(1) {
                    Some(("V", value)) => value,
                    Some(("N", _)) => "(don't send)",
                    _ => "(auto)",
                };
                format!("{name}\t{shown}")
            }),
        );
    }
    /// The preference list of this panel and the text for each entry.
    fn order(&mut self) -> (&mut Vec<String>, ssh::Names) {
        let o = &mut self.profile.options;
        match self.page {
            17 => (&mut o.kex, ssh::KEX),
            18 => (&mut o.host_key_order, ssh::HOST_KEYS),
            _ => (&mut o.ciphers, ssh::CIPHERS),
        }
    }
    unsafe fn show_order(&self) {
        let o = &self.profile.options;
        let (list, names) = match self.page {
            17 => (&o.kex, ssh::KEX),
            18 => (&o.host_key_order, ssh::HOST_KEYS),
            _ => (&o.ciphers, ssh::CIPHERS),
        };
        self.fill(
            44,
            ssh::complete_order(list, names).into_iter().map(|id| {
                let name = names.iter().find(|(n, _)| *n == id);
                name.map_or(id.clone(), |(_, text)| text.to_string())
            }),
        );
    }
    /// Copies the destination of the session to the boxes of the first panel.
    fn spread(&mut self) {
        let port = match self.profile.port {
            0 => String::new(),
            port => port.to_string(),
        };
        if self.profile.protocol == Protocol::Serial {
            self.serial = self.profile.host.clone();
            self.baud = port;
            self.host.clear();
            self.port = "22".into();
        } else {
            self.host = self.profile.host.clone();
            self.port = port;
        }
    }
    fn load(&mut self, name: &str) -> Result<()> {
        self.profiles = load_sessions()?;
        self.profile = self
            .profiles
            .get(name)
            .context("Select a saved session.")?
            .clone();
        self.name = name.into();
        self.loaded = name.into();
        self.spread();
        Ok(())
    }
    unsafe fn selected_name(&self) -> Result<String> {
        let list = self.ctl(LIST);
        let i = SendMessageW(list, LB_GETCURSEL, 0, 0);
        ensure!(i >= 0, "Select a saved session.");
        if i == 0 {
            return Ok(DEFAULT.into());
        }
        self.profiles
            .keys()
            .filter(|n| n.as_str() != DEFAULT)
            .nth(i as usize - 1)
            .cloned()
            .context("Select a saved session.")
    }
    /// The session as it is in the window. Saved ones may lack a host or a port.
    fn settings(&self, complete: bool) -> Result<Profile> {
        let mut p = self.profile.clone();
        let (host, port) = if p.protocol == Protocol::Serial {
            (&self.serial, &self.baud)
        } else {
            (&self.host, &self.port)
        };
        p.host = host.clone();
        p.port = match port.parse() {
            Ok(port) => port,
            Err(_) if port.is_empty() && !complete => 0,
            _ => bail!("Enter a valid port or serial speed."),
        };
        Ok(p)
    }
    unsafe fn store(&mut self, delete: bool) -> Result<()> {
        self.capture()?;
        let name = if delete {
            self.selected_name()?
        } else if self.name.is_empty() {
            DEFAULT.to_string()
        } else {
            self.name.clone()
        };
        // Another window may have saved sessions meanwhile
        let mut profiles = load_sessions()?;
        if delete {
            ensure!(name != DEFAULT, "Default Settings cannot be deleted.");
            if !dialog::confirm(
                self.h,
                "RS-Putty",
                &format!("Delete saved session '{name}'?"),
            ) {
                return Ok(());
            }
            profiles.remove(&name);
            self.name.clear();
        } else {
            let known = name == self.loaded || name == DEFAULT || !profiles.contains_key(&name);
            if !known && !dialog::confirm(self.h, "RS-Putty", &format!("Replace '{name}'?")) {
                return Ok(());
            }
            let mut p = self.settings(false)?;
            p.password = Default::default();
            profiles.insert(name.clone(), p);
            self.loaded = name.clone();
        }
        save_sessions(&profiles)?;
        self.profiles = profiles;
        self.list();
        self.set(NAME, &self.name);
        if !delete {
            SendMessageW(
                self.ctl(LIST),
                LB_SELECTSTRING,
                usize::MAX,
                wide(&name).as_ptr() as isize,
            );
        }
        Ok(())
    }
    unsafe fn open(&mut self) -> Result<()> {
        self.capture()?;
        let mut p = self.settings(true)?;
        p.split_host();
        p.validate()?;
        if self.purpose != Purpose::Open {
            let mut out = std::io::stdout().lock();
            out.write_all(&window::pack(&p, &p.connect_to)?)?;
            out.flush()?;
            PostMessageW(self.h, WM_CLOSE, 0, 0);
            return Ok(());
        }
        let h = self.h as usize;
        self.active = true;
        ShowWindow(self.h, SW_HIDE);
        if let Err(e) = std::thread::Builder::new()
            .name("terminal".into())
            .spawn(move || {
                let opened = if p.options.windows_terminal {
                    console::launch(&p, &p.connect_to)
                } else {
                    window::launch_window(&p, &p.connect_to)
                };
                let failed = if let Err(e) = opened {
                    error(null_mut(), &format!("{e:#}"));
                    true
                } else {
                    false
                };
                PostMessageW(h as HWND, FINISHED, failed as usize, 0);
            })
        {
            self.active = false;
            ShowWindow(self.h, SW_SHOW);
            return Err(e.into());
        }
        Ok(())
    }
    /// Asks for a file and puts its name in an edit box.
    unsafe fn browse(&self, edit: usize, save: bool, title: &str, filters: dialog::Filters) {
        if let Some(name) = dialog::file(self.h, save, title, filters) {
            self.set(edit, &name);
        }
    }
    unsafe fn action(&mut self, id: usize, code: usize) -> Result<()> {
        if self.active {
            return Ok(());
        }
        match id {
            OPEN => return self.open(),
            CANCEL => {
                PostMessageW(self.h, WM_CLOSE, 0, 0);
                return Ok(());
            }
            LINK if code == 0 => {
                let opened = ShellExecuteW(
                    self.h,
                    wide("open").as_ptr(),
                    wide(REPO).as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
                ensure!(opened as usize > 32, "Could not open {REPO}");
                return Ok(());
            }
            ABOUT => {
                window::about(self.h as isize);
                return Ok(());
            }
            _ => {}
        }
        let Some(id) = id.checked_sub(1000) else {
            return Ok(());
        };
        match (self.page, id, code) {
            (0, 49..=51, 0) | (0, 53, 1) => {
                self.capture()?;
                let protocol = match id {
                    49 => Protocol::Ssh,
                    50 => Protocol::Serial,
                    _ => PROTOCOLS[self.choice(53).min(3) as usize],
                };
                if protocol != self.profile.protocol {
                    // Keep a port that the user chose
                    let default = self.port.is_empty()
                        || PROTOCOLS
                            .iter()
                            .chain(&[Protocol::Ssh])
                            .any(|p| self.port == p.default_port().to_string());
                    if protocol != Protocol::Serial && default {
                        self.port = match protocol.default_port() {
                            0 => String::new(),
                            port => port.to_string(),
                        };
                    }
                    self.profile.protocol = protocol;
                }
                self.destination();
            }
            (0, LIST, 2) | (0, 59, 0) if !self.locked(0, 59) => {
                let name = self.selected_name()?;
                self.load(&name)?;
                self.destination();
                self.radio(64, 66, self.profile.options.close);
                self.set(NAME, &name);
                if code == 2
                    && name != DEFAULT
                    && self.settings(true).is_ok_and(|p| !p.host.is_empty())
                {
                    self.open()?;
                }
            }
            (0, 60, 0) => self.store(false)?,
            (0, 61, 0) => self.store(true)?,
            (1, 51, 0) => self.browse(
                50,
                true,
                "Select session log file name",
                &[("Log files", "*.log")],
            ),
            (4, 51, 0) => self.browse(
                50,
                false,
                "Select bell sound file",
                &[("Wave files", "*.wav")],
            ),
            (21, 45, 0) => self.browse(
                44,
                false,
                "Select private key file",
                &[("PuTTY private key files", "*.ppk")],
            ),
            (21, 48, 0) => self.browse(
                47,
                false,
                "Select certificate file",
                &[("Public key files", "*.pub")],
            ),
            (24, 51, 0) => self.browse(50, false, "Select X authority file", &[]),
            _ => return self.edit(id, code),
        }
        Ok(())
    }
    /// Buttons and lists that work on one panel only.
    unsafe fn edit(&mut self, id: usize, code: usize) -> Result<()> {
        match (self.page, id, code) {
            (7, 51, 0) => {
                self.capture()?;
                self.choose_font();
                self.show_font();
            }
            (11, 47, 0) => {
                let class: u8 = self
                    .get(46)
                    .parse()
                    .ok()
                    .context("Enter a class between 0 and 255.")?;
                self.profile.options.classes.resize(256, 0);
                for i in 0..128 {
                    if self.send(44, LB_GETSEL, i, 0) > 0 {
                        self.profile.options.classes[i] = class;
                    }
                }
                self.show_classes();
            }
            (12, 55, 1) => {
                if let Some(rgb) = self
                    .chosen(55)
                    .and_then(|i| self.profile.options.palette.get(i))
                {
                    for (id, value) in [58, 60, 62].into_iter().zip(rgb) {
                        self.set(id, &value.to_string());
                    }
                }
            }
            (12, 58 | 60 | 62, 0x300) => {
                if let Some(i) = self.chosen(55)
                    && let [Ok(r), Ok(g), Ok(b)] = [58, 60, 62].map(|id| self.get(id).parse())
                    && let Some(rgb) = self.profile.options.palette.get_mut(i)
                {
                    *rgb = [r, g, b];
                }
            }
            (12, 63, 0) => {
                let i = self.chosen(55).context("Select a colour from the list.")?;
                let rgb = &mut self.profile.options.palette[i];
                let mut custom = [0xffffff; 16];
                let mut dlg = CHOOSECOLORW {
                    lStructSize: size_of::<CHOOSECOLORW>() as u32,
                    hwndOwner: self.h,
                    rgbResult: u32::from_le_bytes([rgb[0], rgb[1], rgb[2], 0]),
                    lpCustColors: custom.as_mut_ptr(),
                    Flags: CC_FULLOPEN | CC_RGBINIT,
                    ..Default::default()
                };
                if ChooseColorW(&mut dlg) != 0 {
                    let [r, g, b, _] = dlg.rgbResult.to_le_bytes();
                    *rgb = [r, g, b];
                    for (id, value) in [(58, r), (60, g), (62, b)] {
                        self.set(id, &value.to_string());
                    }
                }
            }
            (32, 56, 0) => {
                let i = usize::try_from(self.send(55, CB_GETCURSEL, 0, 0))
                    .ok()
                    .context("Select a set of colours from the list.")?;
                self.profile.options.palette = terminal::SCHEMES[i].1.to_vec();
            }
            (14, 58, 0) => {
                let (name, value) = (self.get(55), read(self.ctl(57)));
                ensure!(
                    !name.is_empty() && !value.is_empty(),
                    "Enter both the variable and its value."
                );
                let env = &mut self.profile.options.env;
                env.retain(|(n, _)| *n != name);
                env.push((name, value));
                env.sort();
                self.set(55, "");
                self.set(57, "");
                self.show_env();
            }
            (14, 59, 0) => {
                let i = self
                    .chosen(61)
                    .context("Select a variable from the list.")?;
                let (name, value) = self.profile.options.env.remove(i);
                self.set(55, &name);
                self.set(57, &value);
                self.show_env();
            }
            (17..=19, 45 | 46, 0) => {
                let i = self.chosen(44).context("Select an entry from the list.")?;
                let (list, names) = self.order();
                *list = ssh::complete_order(list, names);
                let to = if id == 45 {
                    i.checked_sub(1)
                } else {
                    Some(i + 1)
                };
                if let Some(to) = to.filter(|to| *to < list.len()) {
                    list.swap(i, to);
                    self.show_order();
                    self.send(44, LB_SETCURSEL, to, 0);
                }
            }
            (18, 52, 0) => {
                let i = self
                    .chosen(51)
                    .context("Select a host key from the list.")?;
                let key = self.profile.options.accept_keys.remove(i);
                self.set(54, &key);
                self.fill(51, self.profile.options.accept_keys.iter().cloned());
            }
            (18, 55, 0) => {
                let key = self.get(54);
                ensure!(
                    ssh::valid_accept_entry(&key),
                    "Host key is not in a valid format."
                );
                let list = &mut self.profile.options.accept_keys;
                ensure!(
                    !list.contains(&key),
                    "The specified host key is already listed."
                );
                list.push(key);
                self.set(54, "");
                self.fill(51, self.profile.options.accept_keys.iter().cloned());
            }
            (18, 57, 0) => authorities(self.h),
            (23, 47, 1) => {
                let Some((name, _, _)) = self.chosen(47).and_then(|i| ssh::MODES.get(i)) else {
                    return Ok(());
                };
                let saved = self
                    .profile
                    .options
                    .modes
                    .get(*name)
                    .map_or("A", String::as_str);
                let (kind, value) = saved.split_at_checked(1).unwrap_or(("A", ""));
                self.radio(
                    50,
                    52,
                    ["A", "N", "V"].iter().position(|k| *k == kind).unwrap_or(0) as u8,
                );
                self.set(54, if kind == "V" { value } else { "" });
            }
            (23, 55, 0) => {
                let i = self
                    .chosen(47)
                    .context("Select a terminal mode from the list.")?;
                let (name, _, character) = ssh::MODES[i];
                let value = self.get(54);
                let modes = &mut self.profile.options.modes;
                match (50..=52)
                    .position(|id| SendMessageW(self.controls[&id], BM_GETCHECK, 0, 0) == 1)
                {
                    Some(1) => {
                        modes.insert(name.into(), "N".into());
                    }
                    Some(2) => {
                        ensure!(
                            ssh::mode_value(&value, character).is_some(),
                            "\"{value}\" is not a valid value for {name}."
                        );
                        modes.insert(name.into(), format!("V{value}"));
                    }
                    _ => {
                        modes.remove(name);
                    }
                }
                self.show_modes();
            }
            (25, 48, 0) => {
                let i = self
                    .chosen(47)
                    .context("Select a forwarded port from the list.")?;
                let text = self.profile.options.tunnels.remove(i);
                let family = match text.as_bytes().first() {
                    Some(b'4') => 1,
                    Some(b'6') => 2,
                    _ => 0,
                };
                let rest = if family == 0 { &text[..] } else { &text[1..] };
                let (source, target) = rest.split_once('=').unwrap_or((rest, ""));
                self.radio(55, 57, "LRD".find(&source[..1]).unwrap_or(0) as u8);
                self.radio(59, 61, family);
                self.set(51, &source[1..]);
                self.set(53, target);
                self.show_tunnels();
            }
            (25, 62, 0) => {
                let kind = ["L", "R", "D"][self.selected(55, 57) as usize];
                let family = ["", "4", "6"][self.selected(59, 61) as usize];
                let (source, target) = (self.get(51), self.get(53));
                let target = if kind == "D" || target.is_empty() {
                    String::new()
                } else {
                    format!("={target}")
                };
                let text = format!("{family}{kind}{source}{target}");
                Tunnel::parse(&text)?;
                let list = &mut self.profile.options.tunnels;
                ensure!(!list.contains(&text), "Specified forwarding already exists");
                list.push(text);
                self.set(51, "");
                self.set(53, "");
                self.show_tunnels();
            }
            _ => {}
        }
        Ok(())
    }
    unsafe fn show_env(&self) {
        let env = &self.profile.options.env;
        self.fill(61, env.iter().map(|(k, v)| format!("{k}\t{v}")));
    }
    unsafe fn show_tunnels(&self) {
        let list = &self.profile.options.tunnels;
        self.fill(47, list.iter().map(|t| t.replacen('=', "\t", 1)));
    }
    unsafe fn choose_font(&mut self) {
        let o = &mut self.profile.options;
        let mut font = LOGFONTW {
            lfHeight: -((o.font_size as i32 * self.dpi + 36) / 72),
            lfWeight: if o.font_bold { 700 } else { 400 },
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        for (to, c) in font.lfFaceName[..31].iter_mut().zip(o.font.encode_utf16()) {
            *to = c;
        }
        let fixed = if o.font_variable {
            0
        } else {
            CF_FIXEDPITCHONLY
        };
        let mut dlg = CHOOSEFONTW {
            lStructSize: size_of::<CHOOSEFONTW>() as u32,
            hwndOwner: self.h,
            lpLogFont: &mut font,
            Flags: CF_FORCEFONTEXIST | CF_INITTOLOGFONTSTRUCT | CF_SCREENFONTS | fixed,
            ..Default::default()
        };
        if ChooseFontW(&mut dlg) != 0 {
            o.font = from_wide(&font.lfFaceName);
            o.font_size = (dlg.iPointSize.max(10) / 10) as u32;
            o.font_bold = font.lfWeight >= 600;
        }
    }
    unsafe fn event(&mut self, msg: u32, w: usize, l: isize) -> Option<isize> {
        match msg {
            WM_NOTIFY if l != 0 => {
                let info = &*(l as *const NMHDR);
                if info.hwndFrom == self.tree
                    && (info.code == TVN_SELCHANGEDW || info.code == TVN_SELCHANGEDA)
                {
                    PostMessageW(self.h, SWITCH, 0, 0);
                }
                return None;
            }
            SWITCH => {
                let item = SendMessageW(self.tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0);
                if let Some(i) = self.items.iter().position(|v| *v == item)
                    && i != self.page
                {
                    if let Err(e) = self.capture().and_then(|_| self.show_page(i)) {
                        error(self.h, &format!("{e:#}"));
                        SendMessageW(
                            self.tree,
                            TVM_SELECTITEM,
                            TVGN_CARET as usize,
                            self.items[self.page],
                        );
                    }
                }
            }
            WM_COMMAND => {
                if let Err(e) = self.action(w & 65535, w >> 16) {
                    error(self.h, &format!("{e:#}"))
                }
            }
            WM_SETTINGCHANGE => {
                PostMessageW(self.h, THEME, 0, 0);
                return None;
            }
            THEME => {
                if theme::update() {
                    let mut c = GetWindow(self.h, GW_CHILD);
                    while !c.is_null() {
                        theme::style(c);
                        c = GetWindow(c, GW_HWNDNEXT);
                    }
                    self.redraw();
                }
            }
            FINISHED => {
                if w == 0 {
                    PostMessageW(self.h, WM_CLOSE, 0, 0);
                } else {
                    self.active = false;
                    ShowWindow(self.h, SW_SHOW);
                }
            }
            _ => return None,
        }
        Some(0)
    }
}
unsafe fn class_name(h: HWND) -> String {
    let mut name = [0u16; 32];
    let n = GetClassNameW(h, name.as_mut_ptr(), 32);
    String::from_utf16_lossy(&name[..n as usize])
}
/// Goes to the control whose text underlines this letter.
unsafe fn shortcut(parent: HWND, key: char) -> bool {
    let key = key.to_lowercase().next();
    let mut c = GetWindow(parent, GW_CHILD);
    while !c.is_null() {
        let text = read(c).replace("&&", "");
        let mark = text
            .split_once('&')
            .and_then(|(_, rest)| rest.chars().next());
        if mark.and_then(|m| m.to_lowercase().next()) == key && mark.is_some() {
            if class_name(c) == "Static" {
                // The label belongs to the control after it
                let mut to = GetWindow(c, GW_HWNDNEXT);
                while !to.is_null() && GetWindowLongW(to, GWL_STYLE) as u32 & WS_TABSTOP == 0 {
                    to = GetWindow(to, GW_HWNDNEXT);
                }
                if to.is_null() {
                    return false;
                }
                SetFocus(to);
                return true;
            }
            if IsWindowEnabled(c) != 0 && GetWindowLongW(c, GWL_STYLE) & 15 != BS_GROUPBOX {
                SetFocus(c);
                PostMessageW(c, BM_CLICK, 0, 0);
                return true;
            }
        }
        c = GetWindow(c, GW_HWNDNEXT);
    }
    false
}
unsafe extern "system" fn child(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    id: usize,
) -> isize {
    if msg == WM_KEYDOWN {
        let parent = GetParent(h);
        match w as u16 {
            VK_ESCAPE => {
                PostMessageW(parent, WM_CLOSE, 0, 0);
                return 0;
            }
            VK_TAB => {
                let next = GetNextDlgTabItem(parent, h, (GetKeyState(VK_SHIFT as i32) < 0) as i32);
                if !next.is_null() {
                    SetFocus(next);
                }
                return 0;
            }
            VK_UP | VK_LEFT | VK_DOWN | VK_RIGHT
                if GetWindowLongW(h, GWL_STYLE) & 15 == BS_AUTORADIOBUTTON
                    && class_name(h) == "Button" =>
            {
                let back = matches!(w as u16, VK_UP | VK_LEFT);
                let next = GetNextDlgGroupItem(parent, h, back as i32);
                if !next.is_null() && next != h {
                    SetFocus(next);
                    SendMessageW(next, BM_CLICK, 0, 0);
                }
                return 0;
            }
            VK_F1 => {
                window::help(parent as isize);
                return 0;
            }
            VK_RETURN => {
                let class = class_name(h);
                if class == "Button" {
                    SendMessageW(h, BM_CLICK, 0, 0);
                } else if id == 1058 && class == "ListBox" {
                    PostMessageW(parent, WM_COMMAND, id | (2 << 16), h as isize);
                } else {
                    PostMessageW(parent, WM_COMMAND, OPEN, 0);
                }
                return 0;
            }
            _ => {}
        }
    }
    if msg == WM_SETCURSOR && id == LINK {
        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
        return 1;
    }
    if msg == WM_SYSCHAR
        && let Some(key) = char::from_u32(w as u32).filter(|c| c.is_alphanumeric())
        && shortcut(GetParent(h), key)
    {
        return 0;
    }
    if msg == WM_CHAR && matches!(w, 9 | 13 | 27) {
        return 0;
    }
    DefSubclassProc(h, msg, w, l)
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize, _: usize, _: usize) -> isize {
    if let Some(done) = theme::paint(h, msg, w, l) {
        return done;
    }
    UI.with(|ui| ui.try_borrow_mut().ok()?.as_mut()?.event(msg, w, l))
        .unwrap_or_else(|| DefSubclassProc(h, msg, w, l))
}
/// The box with the certification authorities that can vouch for host keys.
struct Authorities {
    list: RefCell<Vec<Authority>>,
    failed: Cell<bool>,
}
impl Authorities {
    const LIST: i32 = 101;
    const NAME: i32 = 105;
    const KEY: i32 = 106;
    const HOSTS: i32 = 108;
    fn fill(&self, h: HWND) {
        dialog::send(h, Self::LIST, LB_RESETCONTENT, 0, 0);
        for a in self.list.borrow().iter() {
            dialog::add(h, Self::LIST, LB_ADDSTRING, &a.name);
        }
    }
    fn chosen(&self, h: HWND) -> Result<usize> {
        usize::try_from(dialog::send(h, Self::LIST, LB_GETCURSEL, 0, 0))
            .ok()
            .context("Select a certification authority from the list.")
    }
    fn act(&self, h: HWND, id: i32) -> Result<()> {
        match id {
            102 => {
                let i = self.chosen(h)?;
                let a = self.list.borrow()[i].clone();
                dialog::set(h, Self::NAME, &a.name);
                dialog::set(h, Self::KEY, &a.key);
                dialog::set(h, Self::HOSTS, &a.hosts);
            }
            103 => {
                let a = Authority {
                    name: dialog::get(h, Self::NAME).trim().into(),
                    key: dialog::get(h, Self::KEY).trim().into(),
                    hosts: dialog::get(h, Self::HOSTS).trim().into(),
                };
                ensure!(
                    !a.name.is_empty(),
                    "Enter a name for this certification authority."
                );
                russh::keys::PublicKey::from_openssh(&a.key)
                    .context("The public key of the authority is not valid.")?;
                ensure!(
                    !a.hosts.is_empty(),
                    "Enter at least one host that this authority may certify."
                );
                ssh::host_matches(&a.hosts, "example.com", 22)
                    .context("The expression with the valid hosts is not correct.")?;
                let mut list = self.list.borrow().clone();
                list.retain(|old| old.name != a.name);
                list.push(a);
                list.sort_by(|a, b| a.name.cmp(&b.name));
                ssh::save_authorities(&list)?;
                *self.list.borrow_mut() = list;
                self.fill(h);
            }
            104 => {
                let i = self.chosen(h)?;
                let mut list = self.list.borrow().clone();
                list.remove(i);
                ssh::save_authorities(&list)?;
                *self.list.borrow_mut() = list;
                self.fill(h);
            }
            107 => {
                let filters = &[("Public key files", "*.pub")];
                if let Some(path) =
                    dialog::file(h, false, "Select public key file of the authority", filters)
                {
                    let text = std::fs::read_to_string(&path)
                        .with_context(|| format!("Could not read {path}"))?;
                    dialog::set(h, Self::KEY, text.trim());
                }
            }
            _ => dialog::close(h, 0),
        }
        Ok(())
    }
}
impl dialog::Handler for Authorities {
    fn init(&self, h: HWND) {
        self.fill(h);
        if self.failed.get() {
            error(
                h,
                "The list of certification authorities could not be read.",
            );
        }
    }
    fn command(&self, h: HWND, id: i32, code: u32) {
        let id = if id == Self::LIST && code == LBN_DBLCLK {
            102
        } else {
            id
        };
        if (matches!(id, 102..=104 | 107) || id <= IDCANCEL)
            && (code == 0 || id == 102)
            && let Err(e) = self.act(h, id)
        {
            error(h, &format!("{e:#}"));
        }
    }
}
fn authorities(owner: HWND) {
    use dialog::{button, edit, group, item, label};
    let read = ssh::load_authorities();
    let handler = Authorities {
        failed: Cell::new(read.is_err()),
        list: RefCell::new(read.unwrap_or_default()),
    };
    let list = WS_BORDER | WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32;
    dialog::run(
        owner,
        dialog::Form {
            title: "RS-Putty trusted host certification authorities",
            size: [280, 212],
            items: vec![
                group(
                    "Load, save or delete a certification authority record",
                    [6, 4, 268, 104],
                ),
                label(
                    "&Name for this CA (shown in the log):",
                    -1,
                    [12, 16, 200, 9],
                ),
                edit("", Authorities::NAME, [12, 26, 196, 13], 0),
                item("LISTBOX", "", Authorities::LIST, [12, 43, 196, 59], list),
                button("&Load", 102, [214, 43, 54, 14]),
                button("&Save", 103, [214, 60, 54, 14]),
                button("&Delete", 104, [214, 77, 54, 14]),
                group("Details of this authority", [6, 112, 268, 72]),
                label(
                    "&Public key of certification authority:",
                    -1,
                    [12, 123, 200, 9],
                ),
                edit("", Authorities::KEY, [12, 133, 196, 13], 0),
                button("Read &file...", 107, [214, 132, 54, 14]),
                label(
                    "&Valid hosts this key is trusted to certify:",
                    -1,
                    [12, 152, 200, 9],
                ),
                edit("", Authorities::HOSTS, [12, 162, 196, 13], 0),
                button("Done", IDOK, [220, 192, 54, 14]),
            ],
        },
        &handler,
    );
}

const USAGE: &str = "rs-putty [options] [user@]host [port]\nrs-putty -load \"saved session\"\n\n\
    -ssh -telnet -rlogin -supdup -raw -serial   protocol\n\
    -P port   -l user   -pw password   -pwfile file\n\
    -i key   -cert file   -agent   -noagent\n\
    -L -R -D [address:]port[:host:port]   forwarded ports\n\
    -A -a   agent forwarding   -X -x   X11 forwarding\n\
    -t -T   terminal   -N   no shell   -C   compression\n\
    -m file   remote commands   -nc host:port   tunnel\n\
    -share   -noshare   -no-trivial-auth   -hostkey key\n\
    -4 -6   -loghost name   -proxycmd command\n\
    -preconnectcommand command   -sercfg settings\n\
    -sessionlog -sshlog -sshrawlog file\n\
    -logoverwrite   -logappend\n\
    -host-ca   authorities that certify host keys\n\
    -cleanup   delete everything that RS-Putty saved\n\
    --dark   --light";
/// Runs what the command line asks for. Returns when the configuration window is needed.
fn start() -> Result<(Option<Profile>, Purpose)> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        Some("--rs-session") => {
            window::run(window::receive()?)?;
            std::process::exit(0);
        }
        Some("--rs-reconfig") => {
            let active = args.get(1).is_some_and(|a| a == "active");
            return Ok((Some(window::receive()?), Purpose::Change { active }));
        }
        _ => {}
    }
    let c = Cmdline::parse(Tool::Putty, args)?;
    if c.flag("-help") || c.flag("--help") {
        dialog::notify(null_mut(), "RS-Putty command line", USAGE, false);
        std::process::exit(0);
    }
    if c.flag("-pgpfp") {
        let text = "The files of RS-Putty have no PGP signatures. Check them with SHA256SUMS.";
        dialog::notify(null_mut(), "RS-Putty", text, false);
        std::process::exit(0);
    }
    if ["-host-ca", "--host-ca", "-host_ca", "--host_ca"]
        .iter()
        .any(|f| c.flag(f))
    {
        unsafe { theme::update() };
        authorities(null_mut());
        std::process::exit(0);
    }
    if c.flag("-cleanup") {
        let dir = config_dir()?;
        let text = format!(
            "This removes ALL saved sessions, host keys and certification authorities of RS-Putty \
             for this user:\n\n{}\n\nTHIS PROCESS WILL DESTROY YOUR SAVED SESSIONS.\nContinue?",
            dir.display()
        );
        if dialog::confirm(null_mut(), "RS-Putty Warning", &text) {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("Could not delete {}", dir.display()))?;
        }
        std::process::exit(0);
    }
    if c.host.is_none() && !c.given("-load") {
        let (p, _) = c.profile(Tool::Putty, None)?;
        return Ok((Some(p), Purpose::Open));
    }
    let (p, ready) = c.profile(Tool::Putty, c.host.as_deref())?;
    if !ready {
        return Ok((Some(p), Purpose::Open));
    }
    if p.options.windows_terminal {
        p.validate()?;
        console::launch(&p, &p.connect_to)?;
    } else {
        window::run(p)?;
    }
    std::process::exit(0)
}
fn main() {
    let (profile, purpose) = match start() {
        Ok(start) => start,
        Err(e) => rs_putty::fail("RS-Putty", &format!("{e:#}")),
    };
    let result = tauri::Builder::default()
        .setup(move |app| {
            let win = tauri::WindowBuilder::new(app, "main")
                .title(match purpose {
                    Purpose::Open => "RS-Putty Configuration",
                    _ => "RS-Putty Reconfiguration",
                })
                .inner_size(450., 410.)
                .resizable(false)
                .maximizable(false)
                .minimizable(false)
                .center()
                .theme(theme::requested().map(|dark| {
                    if dark {
                        tauri::Theme::Dark
                    } else {
                        tauri::Theme::Light
                    }
                }))
                .visible(false)
                .build()?;
            unsafe {
                let h = win.hwnd()?.0 as HWND;
                theme::update();
                let ui = Ui::new(h, profile, purpose).map_err(std::io::Error::other)?;
                let host = ui.ctl(HOST);
                UI.with(|s| *s.borrow_mut() = Some(ui));
                if SetWindowSubclass(h, Some(proc), 12, 0) == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                SendMessageW(
                    h,
                    WM_CHANGEUISTATE,
                    (UIS_SET as usize) | ((UISF_HIDEACCEL as usize) << 16),
                    0,
                );
                win.show()?;
                SetFocus(host);
                RedrawWindow(
                    h,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            }
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(e) = result {
        error(null_mut(), &e.to_string());
    }
}
