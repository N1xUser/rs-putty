#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
use anyhow::{Context, Result, ensure};
use rs_putty::{Profile, Protocol, config_dir, console, theme};
use serde::Deserialize;
use std::{
    cell::RefCell,
    collections::BTreeMap,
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
const DEFAULT: &str = "Default Settings";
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
unsafe fn ask(h: HWND, s: &str) -> bool {
    MessageBoxW(
        h,
        wide(s).as_ptr(),
        wide("rs-putty Security Alert").as_ptr(),
        MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2 | MB_SETFOREGROUND,
    ) == IDYES
}
unsafe fn error(h: HWND, s: &str) {
    MessageBoxW(
        h,
        wide(s).as_ptr(),
        wide("rs-putty").as_ptr(),
        MB_ICONERROR | MB_SETFOREGROUND,
    );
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
}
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
    profiles: BTreeMap<String, Profile>,
    profile: Profile,
    name: String,
    serial: String,
    baud: String,
    host: String,
    port: String,
    active: bool,
}
thread_local! {static UI:RefCell<Option<Ui>>=const{RefCell::new(None)};}
fn blank() -> Profile {
    Profile {
        user: String::new(),
        ..Profile::default()
    }
}
impl Ui {
    unsafe fn new(h: HWND) -> Result<Self> {
        let path = config_dir()?.join("sessions.json");
        let mut profiles: BTreeMap<String, Profile> = if path.try_exists()? {
            serde_json::from_slice(&std::fs::read(path)?)?
        } else {
            BTreeMap::new()
        };
        profiles.entry(DEFAULT.into()).or_insert_with(blank);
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
            profile: profiles[DEFAULT].clone(),
            profiles,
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
            "&Open",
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
        ui.load(DEFAULT)?;
        ui.name.clear();
        ui.show_page(0)?;
        Ok(ui)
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
        let mut was_radio = false;
        for widget in &panel.controls {
            let mut style = widget.style;
            let mut ex = 0;
            let mut r = widget.rect;
            let radio = widget.kind == "Button" && style & 15 == BS_AUTORADIOBUTTON as u32;
            let group = widget.kind == "Button" && style & 15 == BS_GROUPBOX as u32;
            let disabled = !widget.active && widget.kind != "Static" && !group;
            if !radio || !was_radio {
                style |= WS_GROUP;
            }
            was_radio = radio;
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
        self.refresh();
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
        if self.profile.protocol == Protocol::Raw {
            self.select(53, 1)
        }
        if self.profile.protocol == Protocol::Telnet {
            self.select(53, 0)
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
    unsafe fn refresh(&self) {
        let p = &self.profile;
        let o = &p.options;
        match self.page {
            0 => {
                self.destination();
                self.set(NAME, &self.name);
                self.list();
                self.radio(64, 66, o.close);
            }
            1 => {
                self.check(44, !o.log);
                self.check(46, o.log);
                self.set(50, &o.logfile);
                self.radio(54, 56, o.log_mode);
                self.check(57, o.flush);
                self.check(58, o.header);
            }
            2 => {
                self.check(43, o.wrap);
                self.check(45, o.crlf);
                self.check(46, o.lfcr);
                self.radio(53, 55, o.echo);
            }
            3 => self.radio(44, 45, (!o.backspace) as u8),
            4 => self.radio(44, 45, o.bell as u8),
            7 => {
                self.radio(44, 46, o.cursor);
                self.check(47, o.blink);
            }
            8 => self.set(44, &o.title),
            13 => {
                self.set(44, &o.keepalive.to_string());
                self.check(46, o.nodelay);
            }
            14 => {
                self.set(44, &p.user);
                self.radio(46, 47, o.system_user as u8);
                self.set(50, &o.terminal);
            }
            16 => self.set(44, &o.command),
            20 => self.check(47, p.agent),
            21 => self.set(44, &p.key),
            23 => self.check(43, o.no_pty),
            28 => {
                self.set(44, &self.serial);
                self.set(47, &self.baud);
                self.set(49, &o.data_bits.to_string());
                self.set(51, &o.stop_bits.to_string());
                self.select(53, o.parity);
                self.select(55, o.flow);
            }
            29 => self.check(50, o.telnet_newline),
            _ => {}
        }
    }
    unsafe fn capture(&mut self) -> Result<()> {
        let mut o = self.profile.options.clone();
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
                o.close = self.selected(64, 66);
            }
            1 => {
                o.log = self.checked(46);
                o.logfile = self.get(50);
                o.log_mode = self.selected(54, 56);
                o.flush = self.checked(57);
                o.header = self.checked(58);
            }
            2 => {
                o.wrap = self.checked(43);
                o.crlf = self.checked(45);
                o.lfcr = self.checked(46);
                o.echo = self.selected(53, 55);
            }
            3 => o.backspace = self.checked(44),
            4 => o.bell = self.checked(45),
            7 => {
                o.cursor = self.selected(44, 46);
                o.blink = self.checked(47);
            }
            8 => o.title = self.get(44),
            13 => {
                o.keepalive = self
                    .get(44)
                    .parse()
                    .context("Enter a keepalive interval between 0 and 86400 seconds.")?;
                ensure!(o.keepalive <= 86400, "Keepalive interval too large");
                o.nodelay = self.checked(46);
            }
            14 => {
                self.profile.user = self.get(44);
                o.system_user = self.checked(47);
                o.terminal = self.get(50);
            }
            16 => o.command = self.get(44),
            20 => {
                self.profile.agent = self.checked(47);
                if self.profile.agent {
                    self.profile.key.clear();
                }
            }
            21 => {
                self.profile.key = self.get(44);
                if !self.profile.key.is_empty() {
                    self.profile.agent = false;
                }
            }
            23 => o.no_pty = self.checked(43),
            28 => {
                self.serial = self.get(44);
                self.baud = self.get(47);
                o.data_bits = self.get(49).parse().context("Data bits must be 5 to 8")?;
                ensure!((5..=8).contains(&o.data_bits), "Data bits must be 5 to 8");
                o.stop_bits = self.get(51).parse().context("Stop bits must be 1 or 2")?;
                ensure!(matches!(o.stop_bits, 1 | 2), "Stop bits must be 1 or 2");
                o.parity = self.choice(53);
                o.flow = self.choice(55);
            }
            29 => o.telnet_newline = self.checked(50),
            _ => {}
        }
        self.profile.options = o;
        Ok(())
    }
    fn load(&mut self, name: &str) -> Result<()> {
        self.profile = self
            .profiles
            .get(name)
            .context("Select a saved session.")?
            .clone();
        self.name = name.into();
        if self.profile.protocol == Protocol::Serial {
            self.serial = self.profile.host.clone();
            self.baud = self.profile.port.to_string();
            self.host.clear();
            self.port = "22".into();
        } else {
            self.host = self.profile.host.clone();
            self.port = self.profile.port.to_string();
        }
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
    fn settings(&self) -> Result<Profile> {
        let mut p = self.profile.clone();
        let (host, port) = if p.protocol == Protocol::Serial {
            (&self.serial, &self.baud)
        } else {
            (&self.host, &self.port)
        };
        p.host = host.clone();
        p.port = port
            .parse()
            .context("Enter a valid port or serial speed.")?;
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
        let mut profiles = self.profiles.clone();
        if delete {
            ensure!(name != DEFAULT, "Default Settings cannot be deleted.");
            if !ask(self.h, &format!("Delete saved session '{name}'?")) {
                return Ok(());
            }
            profiles.remove(&name);
            self.name.clear();
        } else {
            if profiles.contains_key(&name) && !ask(self.h, &format!("Replace '{name}'?")) {
                return Ok(());
            }
            profiles.insert(name.clone(), self.settings()?);
        }
        let dir = config_dir()?;
        let tmp = dir.join(format!("sessions-{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&profiles)?)?;
        std::fs::rename(tmp, dir.join("sessions.json"))?;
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
        let mut p = self.settings()?;
        if p.protocol == Protocol::Ssh {
            if let Some((user, host)) = p.host.rsplit_once('@') {
                p.user = user.to_owned();
                p.host = host.to_owned();
            }
            if p.host.starts_with('[') && p.host.ends_with(']') {
                p.host = p.host[1..p.host.len() - 1].to_owned();
            }
        }
        let mut test = p.clone();
        if test.user.is_empty() {
            test.user = "prompt".into();
        }
        test.validate()?;
        if matches!(p.protocol, Protocol::Raw | Protocol::Telnet)
            && !ask(self.h, "This connection is unencrypted. Continue?")
        {
            return Ok(());
        }
        let h = self.h as usize;
        self.active = true;
        ShowWindow(self.h, SW_HIDE);
        if let Err(e) = std::thread::Builder::new()
            .name("terminal".into())
            .spawn(move || {
                let failed = if let Err(e) = console::launch(p) {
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
    unsafe fn browse(&self, save: bool) {
        let mut buf = [0u16; 4096];
        let mut dlg = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.h,
            lpstrFile: buf.as_mut_ptr(),
            nMaxFile: buf.len() as u32,
            Flags: OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | if save { 0 } else { OFN_FILEMUSTEXIST },
            ..Default::default()
        };
        let ok = if save {
            GetSaveFileNameW(&mut dlg)
        } else {
            GetOpenFileNameW(&mut dlg)
        };
        if ok != 0 {
            SetWindowTextW(self.ctl(if save { 50 } else { 44 }), buf.as_ptr());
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
                MessageBoxW(self.h,wide("rs-putty 0.4.0\r\nIndependent SSH, Telnet, raw TCP and serial client for Windows, written in Rust.\r\n\r\nNot affiliated with the PuTTY project. The configuration layout is based on PuTTY 0.81.\r\nCopyright 1997–2024 Simon Tatham and contributors.\r\nSee LICENCE-PuTTY.txt.\r\n\r\nUnavailable options are disabled. Terminal appearance, copy and paste follow your Windows console profile.").as_ptr(),wide("About rs-putty").as_ptr(),MB_ICONINFORMATION);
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
                    _ if self.choice(53) == 0 => Protocol::Telnet,
                    _ => Protocol::Raw,
                };
                if protocol != self.profile.protocol {
                    if protocol == Protocol::Ssh {
                        self.port = "22".into()
                    }
                    if protocol == Protocol::Telnet {
                        self.port = "23".into()
                    }
                    if protocol == Protocol::Raw {
                        self.port.clear();
                    }
                    self.profile.protocol = protocol;
                }
                self.destination();
            }
            (0, LIST, 2) | (0, 59, 0) => {
                let name = self.selected_name()?;
                self.load(&name)?;
                self.destination();
                self.radio(64, 66, self.profile.options.close);
                self.set(NAME, &name);
                if code == 2 && (!self.host.is_empty() || self.profile.protocol == Protocol::Serial)
                {
                    self.open()?;
                }
            }
            (0, 60, 0) => self.store(false)?,
            (0, 61, 0) => self.store(true)?,
            (1, 51, 0) => self.browse(true),
            (21, 45, 0) => self.browse(false),
            _ => {}
        }
        Ok(())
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
            VK_RETURN => {
                let mut cls = [0u16; 24];
                let n = GetClassNameW(h, cls.as_mut_ptr(), 24);
                let class = String::from_utf16_lossy(&cls[..n as usize]);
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
fn main() {
    let result = tauri::Builder::default()
        .setup(|app| {
            let win = tauri::WindowBuilder::new(app, "main")
                .title("rs-putty Configuration")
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
                let ui = Ui::new(h).map_err(std::io::Error::other)?;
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
        unsafe { error(null_mut(), &e.to_string()) }
    }
}
