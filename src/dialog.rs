//! Message boxes, file choosers and small windows built from a list of controls.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{theme, transport::Trust};
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{Console::*, LibraryLoader::GetModuleHandleW},
    UI::{
        Controls::{Dialogs::*, *},
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
/// True when the program owns its console, that is, when it was not started from one.
pub fn graphical() -> bool {
    let mut list = [0; 2];
    unsafe {
        let own = GetConsoleProcessList(list.as_mut_ptr(), 2) <= 1;
        if own {
            FreeConsole();
        }
        own
    }
}
fn message(owner: HWND, title: &str, body: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(owner, w(body).as_ptr(), w(title).as_ptr(), flags) }
}
pub fn notify(owner: HWND, title: &str, body: &str, error: bool) {
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    message(owner, title, body, icon | MB_SETFOREGROUND);
}
/// Asks a question whose safe answer is no.
pub fn confirm(owner: HWND, title: &str, body: &str) -> bool {
    let flags = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND;
    message(owner, title, body, flags) == IDYES
}
/// Pairs of description and pattern, such as `("Text files", "*.txt")`.
pub type Filters<'a> = &'a [(&'a str, &'a str)];
pub fn file(owner: HWND, save: bool, title: &str, filters: Filters) -> Option<String> {
    let mut buf = [0u16; 4096];
    let title = w(title);
    let mut filter = vec![];
    for (name, pattern) in filters.iter().chain(&[("All files", "*.*")]) {
        filter.extend(w(&format!("{name} ({pattern})")));
        filter.extend(w(pattern));
    }
    filter.push(0);
    let default = filters
        .first()
        .and_then(|(_, p)| p.split(';').next()?.strip_prefix("*."))
        .map(w);
    let ask = if save {
        OFN_OVERWRITEPROMPT | OFN_HIDEREADONLY
    } else {
        OFN_FILEMUSTEXIST | OFN_HIDEREADONLY
    };
    let mut dlg = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: title.as_ptr(),
        lpstrFilter: filter.as_ptr(),
        lpstrFile: buf.as_mut_ptr(),
        lpstrDefExt: default.as_ref().map_or(null(), |d| d.as_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | ask,
        ..Default::default()
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut dlg)
        } else {
            GetOpenFileNameW(&mut dlg)
        }
    };
    (ok != 0).then(|| crate::from_wide(&buf))
}

/// One control of a window. The position uses dialog units.
pub struct Item {
    pub class: &'static str,
    pub text: String,
    pub id: i32,
    pub rect: [i32; 4],
    pub style: u32,
}
pub fn item(class: &'static str, text: &str, id: i32, rect: [i32; 4], style: u32) -> Item {
    Item {
        class,
        text: text.into(),
        id,
        rect,
        style,
    }
}
pub fn label(text: &str, id: i32, rect: [i32; 4]) -> Item {
    // SS_NOPREFIX would hide the keyboard shortcuts, so callers escape the text
    item("STATIC", text, id, rect, 0)
}
pub fn button(text: &str, id: i32, rect: [i32; 4]) -> Item {
    let default = if id == IDOK { BS_DEFPUSHBUTTON } else { 0 };
    item("BUTTON", text, id, rect, WS_TABSTOP | default as u32)
}
pub fn radio(text: &str, id: i32, rect: [i32; 4], first: bool) -> Item {
    let first = if first { WS_GROUP | WS_TABSTOP } else { 0 };
    item("BUTTON", text, id, rect, first | BS_AUTORADIOBUTTON as u32)
}
pub fn group(text: &str, rect: [i32; 4]) -> Item {
    item("BUTTON", text, -1, rect, BS_GROUPBOX as u32)
}
pub fn edit(text: &str, id: i32, rect: [i32; 4], style: i32) -> Item {
    let style = WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL | style) as u32;
    item("EDIT", text, id, rect, style)
}
/// Reacts to a window. The methods take `&self` because message boxes can
/// deliver more messages before the first one ends.
pub trait Handler {
    fn init(&self, _h: HWND) {}
    fn command(&self, h: HWND, id: i32, _code: u32) {
        if id == IDOK || id == IDCANCEL {
            close(h, id as isize);
        }
    }
    fn message(&self, _h: HWND, _msg: u32, _wp: usize, _lp: isize) -> Option<isize> {
        None
    }
}
pub struct Form<'a> {
    pub title: &'a str,
    pub size: [i32; 2],
    pub items: Vec<Item>,
}
struct State {
    items: Vec<Item>,
    title: String,
    handler: *const dyn Handler,
    /// Set for windows that do not block their owner. They own the handler.
    owned: Option<Box<dyn Handler>>,
    font: RefCell<HFONT>,
}
pub fn close(h: HWND, result: isize) {
    unsafe {
        let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const State;
        if !p.is_null() && (*p).owned.is_some() {
            DestroyWindow(h);
        } else {
            EndDialog(h, result);
        }
    }
}
/// The font of the system message boxes, for the resolution of a window.
pub unsafe fn font(h: HWND) -> HFONT {
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
    let mut m = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    let size = m.cbSize;
    SystemParametersInfoForDpi(
        SPI_GETNONCLIENTMETRICS,
        size,
        &mut m as *mut _ as *mut _,
        0,
        GetDpiForWindow(h),
    );
    CreateFontIndirectW(&m.lfMessageFont)
}
unsafe extern "system" fn dialog(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, lp);
        let s = &*(lp as *const State);
        SetWindowTextW(h, w(&s.title).as_ptr());
        let instance = GetModuleHandleW(null());
        let icon = LoadIconW(instance, 32512 as *const u16);
        SendMessageW(h, WM_SETICON, ICON_SMALL as usize, icon as isize);
        SendMessageW(h, WM_SETICON, ICON_BIG as usize, icon as isize);
        *s.font.borrow_mut() = font(h);
        for i in &s.items {
            let mut r = RECT {
                left: i.rect[0],
                top: i.rect[1],
                right: i.rect[2],
                bottom: i.rect[3],
            };
            MapDialogRect(h, &mut r);
            let control = CreateWindowExW(
                0,
                w(i.class).as_ptr(),
                w(&i.text).as_ptr(),
                i.style | WS_CHILD | WS_VISIBLE,
                r.left,
                r.top,
                r.right,
                r.bottom,
                h,
                i.id as isize as HMENU,
                instance,
                null(),
            );
            SendMessageW(control, WM_SETFONT, *s.font.borrow() as usize, 0);
            theme::style(control);
        }
        theme::style(h);
        (*s.handler).init(h);
        // Zero means that the handler or the template chose the focus
        let first = GetNextDlgTabItem(h, null_mut(), 0);
        if !first.is_null() {
            SendMessageW(h, WM_NEXTDLGCTL, first as usize, 1);
        }
        return 0;
    }
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const State;
    if p.is_null() {
        return 0;
    }
    let s = &*p;
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        DeleteObject(*s.font.borrow());
        if s.owned.is_some() {
            drop(Box::from_raw(p as *mut State));
        }
        return 0;
    }
    if let Some(result) = (*s.handler).message(h, msg, wp, lp) {
        SetWindowLongPtrW(h, 0, result);
        return 1;
    }
    if msg == WM_COMMAND {
        (*s.handler).command(h, (wp & 0xffff) as i32, (wp >> 16) as u32);
        return 1;
    }
    if let Some(result) = theme::paint(h, msg, wp, lp) {
        SetWindowLongPtrW(h, 0, result);
        return result;
    }
    0
}
#[repr(C, align(4))]
struct Template {
    head: DLGTEMPLATE,
    /// Menu, class, title, font size, weight, italic and name.
    tail: [u16; 3 + 1 + 13],
}
fn template(size: [i32; 2], style: u32) -> Template {
    let mut tail = [0; 17];
    tail[3] = 8;
    for (i, c) in "MS Shell Dlg".encode_utf16().enumerate() {
        tail[4 + i] = c;
    }
    Template {
        head: DLGTEMPLATE {
            style: WS_POPUP
                | WS_CAPTION
                | WS_SYSMENU
                | (DS_CENTER | DS_MODALFRAME | DS_SETFONT) as u32
                | style,
            cx: size[0] as i16,
            cy: size[1] as i16,
            ..Default::default()
        },
        tail,
    }
}
/// Shows a window and waits until it closes.
pub fn run(owner: HWND, form: Form, handler: &dyn Handler) -> isize {
    let t = template(form.size, DS_SETFOREGROUND as u32);
    // SAFETY: the window ends before this function returns, so the borrow outlives it.
    let handler: *const (dyn Handler + 'static) = unsafe { std::mem::transmute(handler) };
    let s = State {
        items: form.items,
        title: form.title.into(),
        handler,
        owned: None,
        font: RefCell::new(null_mut()),
    };
    unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            &t.head,
            owner,
            Some(dialog),
            &s as *const _ as isize,
        )
    }
}
/// Shows a window that lives until it is closed, without blocking its owner.
pub fn create(owner: HWND, form: Form, handler: Box<dyn Handler>) -> HWND {
    let t = template(form.size, WS_VISIBLE | WS_MINIMIZEBOX);
    let s = Box::new(State {
        items: form.items,
        title: form.title.into(),
        handler: &*handler,
        owned: Some(handler),
        font: RefCell::new(null_mut()),
    });
    unsafe {
        CreateDialogIndirectParamW(
            GetModuleHandleW(null()),
            &t.head,
            owner,
            Some(dialog),
            Box::into_raw(s) as isize,
        )
    }
}
pub fn get(h: HWND, id: i32) -> Zeroizing<String> {
    unsafe {
        let c = GetDlgItem(h, id);
        let mut buf = Zeroizing::new(vec![0u16; GetWindowTextLengthW(c) as usize + 1]);
        let n = GetWindowTextW(c, buf.as_mut_ptr(), buf.len() as i32);
        Zeroizing::new(String::from_utf16_lossy(&buf[..n as usize]))
    }
}
pub fn set(h: HWND, id: i32, text: &str) {
    unsafe { SetDlgItemTextW(h, id, w(text).as_ptr()) };
}
pub fn checked(h: HWND, id: i32) -> bool {
    unsafe { IsDlgButtonChecked(h, id) == BST_CHECKED }
}
pub fn set_checked(h: HWND, id: i32, on: bool) {
    unsafe { CheckDlgButton(h, id, if on { BST_CHECKED } else { BST_UNCHECKED }) };
}
pub fn enable(h: HWND, id: i32, on: bool) {
    unsafe { EnableWindow_(GetDlgItem(h, id), on) };
}
#[allow(non_snake_case)]
unsafe fn EnableWindow_(h: HWND, on: bool) {
    windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(h, on as i32);
}
pub fn show(h: HWND, id: i32, on: bool) {
    unsafe { ShowWindow(GetDlgItem(h, id), if on { SW_SHOW } else { SW_HIDE }) };
}
pub fn send(h: HWND, id: i32, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendDlgItemMessageW(h, id, msg, wp, lp) }
}
/// Adds a line to a list box or a drop-down list.
pub fn add(h: HWND, id: i32, msg: u32, text: &str) {
    send(h, id, msg, 0, w(text).as_ptr() as isize);
}

struct Prompt {
    value: RefCell<Zeroizing<String>>,
}
impl Handler for Prompt {
    fn command(&self, h: HWND, id: i32, _: u32) {
        if id == IDOK {
            *self.value.borrow_mut() = get(h, 102);
        }
        if id == IDOK || id == IDCANCEL {
            close(h, id as isize);
        }
    }
}
/// Asks for one line of text. `echo` shows what is typed.
pub fn ask(owner: HWND, title: &str, text: &str, echo: bool) -> Result<Zeroizing<String>> {
    let hidden = if echo { 0 } else { ES_PASSWORD };
    let form = Form {
        title,
        size: [232, 72],
        items: vec![
            edit("", 102, [10, 26, 212, 14], hidden),
            label(&text.trim_end().replace('&', "&&"), 101, [10, 7, 212, 18]),
            button("OK", IDOK, [112, 50, 52, 14]),
            button("Cancel", IDCANCEL, [170, 50, 52, 14]),
        ],
    };
    let p = Prompt {
        value: Default::default(),
    };
    ensure!(
        run(owner, form, &p) == IDOK as isize,
        "Operation cancelled."
    );
    Ok(p.value.into_inner())
}
pub fn password(owner: HWND, title: &str, text: &str) -> Result<Zeroizing<String>> {
    ask(owner, title, text, false)
}

struct HostKey;
impl Handler for HostKey {
    fn init(&self, h: HWND) {
        unsafe {
            let icon = LoadIconW(null_mut(), IDI_WARNING);
            send(h, 200, STM_SETICON, icon as usize, 0);
            windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(MB_ICONWARNING);
        }
    }
    fn command(&self, h: HWND, id: i32, _: u32) {
        if [IDOK, IDCANCEL, IDIGNORE].contains(&id) {
            close(h, id as isize);
        }
    }
}
/// Asks what to do with a host key that is unknown or has changed.
pub fn host_key(owner: HWND, question: &str) -> Trust {
    let text = question.replace('&', "&&").replace('\n', "\r\n");
    let form = Form {
        title: "RS-Putty Security Alert",
        size: [310, 158],
        items: vec![
            button("Cancel", IDCANCEL, [246, 138, 56, 14]),
            item("STATIC", "", 200, [8, 8, 21, 20], SS_ICON),
            label(&text, 101, [38, 8, 264, 122]),
            button("&Accept", IDOK, [114, 138, 56, 14]),
            button("Connect &Once", IDIGNORE, [174, 138, 68, 14]),
        ],
    };
    match run(owner, form, &HostKey) as i32 {
        IDOK => Trust::Save,
        IDIGNORE => Trust::Once,
        _ => Trust::Reject,
    }
}
const SS_ICON: u32 = 3;
