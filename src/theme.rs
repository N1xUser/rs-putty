//! Light and dark colours for the Win32 controls of the configuration window.
//!
//! Painting never touches the state of the window, so it also works while a
//! message box is open or a panel is being rebuilt.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::dialog::w as wide;
use std::{
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::*, Registry::*},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::*,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

static DARK: AtomicBool = AtomicBool::new(false);

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    r | g << 8 | b << 16
}
const BACK: COLORREF = rgb(32, 32, 32);
const FIELD: COLORREF = rgb(43, 43, 43);
const TEXT: COLORREF = rgb(240, 240, 240);
const DIM: COLORREF = rgb(140, 140, 140);
const LINE: COLORREF = rgb(80, 80, 80);
const LINK_DARK: COLORREF = rgb(96, 205, 255);
const LINK_LIGHT: COLORREF = rgb(0, 90, 180);

pub fn dark() -> bool {
    DARK.load(Relaxed)
}
/// `--dark` and `--light` take priority over the Windows setting.
pub fn requested() -> Option<bool> {
    std::env::args().skip(1).find_map(|arg| match arg.as_str() {
        "--dark" => Some(true),
        "--light" => Some(false),
        _ => None,
    })
}
unsafe fn high_contrast() -> bool {
    let mut info = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        info.cbSize,
        &mut info as *mut _ as *mut _,
        0,
    ) != 0
        && info.dwFlags & HCF_HIGHCONTRASTON != 0
}
unsafe fn windows_build() -> u32 {
    let mut buf = [0u16; 16];
    let mut size = size_of_val(&buf) as u32;
    let status = RegGetValueW(
        HKEY_LOCAL_MACHINE,
        wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").as_ptr(),
        wide("CurrentBuildNumber").as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut size,
    );
    if status != ERROR_SUCCESS {
        return 0;
    }
    let len = buf.iter().position(|n| *n == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).parse().unwrap_or(0)
}
unsafe fn windows_is_dark() -> bool {
    let mut light = 1u32;
    let mut size = 4;
    let status = RegGetValueW(
        HKEY_CURRENT_USER,
        wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
        wide("AppsUseLightTheme").as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        &mut light as *mut _ as *mut _,
        &mut size,
    );
    status == ERROR_SUCCESS && light == 0
}
unsafe fn uxtheme(ordinal: usize) -> FARPROC {
    let lib = GetModuleHandleW(wide("uxtheme.dll").as_ptr());
    if lib.is_null() {
        return None;
    }
    GetProcAddress(lib, ordinal as *const u8)
}
/// Chooses the mode and returns whether it changed.
pub unsafe fn update() -> bool {
    // The dark control themes need Windows 10 version 1903. High contrast keeps the system colours.
    let supported = windows_build() >= 18362;
    let on = supported && !high_contrast() && requested().unwrap_or_else(|| windows_is_dark());
    if supported && let Some(f) = uxtheme(135) {
        // SetPreferredAppMode, with ForceDark = 2 and ForceLight = 3
        let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set(if on { 2 } else { 3 });
    }
    DARK.swap(on, Relaxed) != on
}
unsafe fn set_theme(h: HWND, name: &str) {
    if let Some(f) = uxtheme(133) {
        // AllowDarkModeForWindow
        let allow: unsafe extern "system" fn(HWND, i32) -> i32 = std::mem::transmute(f);
        allow(h, dark() as i32);
    }
    let name = wide(name);
    SetWindowTheme(h, if dark() { name.as_ptr() } else { null() }, null());
}
/// Applies the current mode to the title bar and scroll bar of a window.
pub unsafe fn window_frame(h: HWND) {
    use windows_sys::Win32::Graphics::Dwm::*;
    set_theme(h, "DarkMode_Explorer");
    let on = dark() as i32;
    let attribute = DWMWA_USE_IMMERSIVE_DARK_MODE as u32;
    DwmSetWindowAttribute(h, attribute, &on as *const _ as *const _, 4);
}
unsafe fn class(h: HWND) -> String {
    let mut buf = [0u16; 24];
    let n = GetClassNameW(h, buf.as_mut_ptr(), 24);
    String::from_utf16_lossy(&buf[..n as usize])
}
unsafe fn button_kind(h: HWND) -> i32 {
    GetWindowLongPtrW(h, GWL_STYLE) as i32 & BS_TYPEMASK
}
/// Applies the current mode to one control.
pub unsafe fn style(h: HWND) {
    match class(h).as_str() {
        "Edit" => set_theme(h, "DarkMode_CFD"),
        "ComboBox" => {
            set_theme(h, "DarkMode_CFD");
            let mut info = COMBOBOXINFO {
                cbSize: size_of::<COMBOBOXINFO>() as u32,
                ..Default::default()
            };
            if GetComboBoxInfo(h, &mut info) != 0 {
                set_theme(info.hwndList, "DarkMode_Explorer");
            }
        }
        "Button" => {
            set_theme(h, "DarkMode_Explorer");
            if button_kind(h) == BS_GROUPBOX {
                SetWindowSubclass(h, Some(group), 2, 0);
            }
        }
        "SysTreeView32" => {
            set_theme(h, "DarkMode_Explorer");
            SetWindowSubclass(h, Some(border), 2, 0);
            let (back, text, line) = if dark() {
                (FIELD as isize, TEXT as isize, DIM as isize)
            } else {
                (-1, -1, CLR_DEFAULT as isize)
            };
            SendMessageW(h, TVM_SETBKCOLOR, 0, back);
            SendMessageW(h, TVM_SETTEXTCOLOR, 0, text);
            SendMessageW(h, TVM_SETLINECOLOR, 0, line);
        }
        "ListBox" => {
            set_theme(h, "DarkMode_Explorer");
            SetWindowSubclass(h, Some(border), 2, 0);
        }
        _ => {}
    }
}
unsafe fn fill(dc: HDC, r: &RECT, color: COLORREF) {
    SetDCBrushColor(dc, color);
    FillRect(dc, r, GetStockObject(DC_BRUSH));
}
unsafe fn frame(dc: HDC, r: &RECT, color: COLORREF) {
    SetDCBrushColor(dc, color);
    FrameRect(dc, r, GetStockObject(DC_BRUSH));
}
unsafe fn caption(h: HWND) -> Vec<u16> {
    let mut buf = vec![0; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    buf.truncate(n as usize);
    buf
}
unsafe fn text(dc: HDC, h: HWND, r: &mut RECT, format: u32) {
    let s = caption(h);
    let old = SelectObject(dc, SendMessageW(h, WM_GETFONT, 0, 0) as HGDIOBJ);
    DrawTextW(dc, s.as_ptr(), s.len() as i32, r, format);
    SelectObject(dc, old);
}
unsafe fn hide_accel(h: HWND) -> u32 {
    if SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEACCEL != 0 {
        DT_HIDEPREFIX
    } else {
        0
    }
}
/// Replaces the bright sunken border of lists.
unsafe extern "system" fn border(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    let done = DefSubclassProc(h, msg, w, l);
    if msg == WM_NCPAINT && dark() {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r);
        OffsetRect(&mut r, -r.left, -r.top);
        let dc = GetWindowDC(h);
        frame(dc, &r, LINE);
        InflateRect(&mut r, -1, -1);
        frame(dc, &r, FIELD);
        ReleaseDC(h, dc);
    }
    done
}
/// Paints a group box, whose text colour Windows does not let the parent choose.
unsafe extern "system" fn group(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    if msg != WM_PAINT || !dark() {
        return DefSubclassProc(h, msg, w, l);
    }
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h, &mut ps);
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    let mut label = r;
    let flags = DT_SINGLELINE | hide_accel(h);
    text(dc, h, &mut label, flags | DT_CALCRECT);
    let height = if label.bottom > 0 { label.bottom } else { 13 };
    r.top = height / 2;
    frame(dc, &r, LINE);
    if GetWindowTextLengthW(h) > 0 {
        let pad = height / 5;
        OffsetRect(&mut label, height * 2 / 3, 0);
        let mut gap = label;
        InflateRect(&mut gap, pad, 0);
        fill(dc, &gap, BACK);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, TEXT);
        text(dc, h, &mut label, flags);
    }
    EndPaint(h, &ps);
    0
}
/// Paints a check box or radio button with light text, or a disabled button with grey text.
unsafe fn toggle(item: &NMCUSTOMDRAW) -> bool {
    let h = item.hdr.hwndFrom;
    let part = match button_kind(h) {
        BS_AUTORADIOBUTTON | BS_RADIOBUTTON => BP_RADIOBUTTON,
        BS_AUTOCHECKBOX | BS_CHECKBOX => BP_CHECKBOX,
        BS_PUSHBUTTON if item.uItemState & CDIS_DISABLED != 0 => BP_PUSHBUTTON,
        _ => return false,
    };
    let theme = OpenThemeData(h, wide("Button").as_ptr());
    if theme == 0 {
        return false;
    }
    let on = |flag| item.uItemState & flag != 0;
    let disabled = on(CDIS_DISABLED);
    let mut state = if disabled {
        4
    } else if on(CDIS_SELECTED) {
        3
    } else if on(CDIS_HOT) {
        2
    } else {
        1
    };
    if SendMessageW(h, BM_GETCHECK, 0, 0) == 1 {
        state += 4;
    }
    let dc = item.hdc;
    let mut r = item.rc;
    fill(dc, &r, BACK);
    if part == BP_PUSHBUTTON {
        DrawThemeBackground(theme, dc, part, state, &r, null());
        CloseThemeData(theme);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, DIM);
        let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | hide_accel(h);
        text(dc, h, &mut r, flags);
        return true;
    }
    let mut size = SIZE::default();
    GetThemePartSize(theme, dc, part, state, null(), TS_DRAW, &mut size);
    let top = r.top + (r.bottom - r.top - size.cy) / 2;
    let glyph = RECT {
        left: r.left,
        top,
        right: r.left + size.cx,
        bottom: top + size.cy,
    };
    DrawThemeBackground(theme, dc, part, state, &glyph, null());
    CloseThemeData(theme);
    r.left = glyph.right + size.cx / 4;
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, if disabled { DIM } else { TEXT });
    let flags = DT_SINGLELINE | DT_VCENTER | hide_accel(h);
    text(dc, h, &mut r, flags);
    let cues = SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32;
    if on(CDIS_FOCUS) && cues & UISF_HIDEFOCUS == 0 {
        DrawFocusRect(dc, &r);
    }
    true
}
/// Paints the heading of the panel.
unsafe fn heading(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let mut r = item.rcItem;
    if dark() {
        fill(dc, &r, FIELD);
        frame(dc, &r, LINE);
        SetTextColor(dc, TEXT);
    } else {
        FillRect(dc, &r, GetSysColorBrush(COLOR_BTNFACE));
        FrameRect(dc, &r, GetSysColorBrush(COLOR_BTNHIGHLIGHT));
        r.top += 1;
        r.left += 1;
        FrameRect(dc, &r, GetSysColorBrush(COLOR_BTNHIGHLIGHT));
        OffsetRect(&mut r, -1, -1);
        FrameRect(dc, &r, GetSysColorBrush(COLOR_BTNSHADOW));
        SetTextColor(dc, GetSysColor(COLOR_BTNTEXT));
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    text(dc, item.hwndItem, &mut r, flags);
}
/// Paints an owner-drawn button as an underlined link.
unsafe fn link(item: &DRAWITEMSTRUCT) {
    let (dc, h) = (item.hDC, item.hwndItem);
    let mut r = item.rcItem;
    if dark() {
        fill(dc, &r, BACK);
        SetTextColor(dc, LINK_DARK);
    } else {
        FillRect(dc, &r, GetSysColorBrush(COLOR_BTNFACE));
        SetTextColor(
            dc,
            if high_contrast() {
                GetSysColor(COLOR_HOTLIGHT)
            } else {
                LINK_LIGHT
            },
        );
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let mut font = LOGFONTW::default();
    GetObjectW(
        SendMessageW(h, WM_GETFONT, 0, 0) as HGDIOBJ,
        size_of::<LOGFONTW>() as i32,
        &mut font as *mut _ as *mut _,
    );
    font.lfUnderline = 1;
    let font = CreateFontIndirectW(&font);
    let old = SelectObject(dc, font);
    let s = caption(h);
    let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut r, flags);
    SelectObject(dc, old);
    DeleteObject(font);
    if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
        DrawFocusRect(dc, &item.rcItem);
    }
}
/// Answers the painting messages of the window. `None` leaves them to Windows.
pub unsafe fn paint(h: HWND, msg: u32, w: usize, l: isize) -> Option<isize> {
    match msg {
        WM_ERASEBKGND => {
            let mut r = RECT::default();
            GetClientRect(h, &mut r);
            if dark() {
                fill(w as HDC, &r, BACK);
            } else {
                FillRect(w as HDC, &r, GetSysColorBrush(COLOR_BTNFACE));
            }
            Some(1)
        }
        WM_DRAWITEM if l != 0 => {
            let item = &*(l as *const DRAWITEMSTRUCT);
            match item.CtlType {
                ODT_STATIC => heading(item),
                ODT_BUTTON => link(item),
                _ => return None,
            }
            Some(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX if dark() => {
            let dc = w as HDC;
            let field = matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX);
            let back = if field { FIELD } else { BACK };
            SetTextColor(dc, TEXT);
            SetBkColor(dc, back);
            SetDCBrushColor(dc, back);
            Some(GetStockObject(DC_BRUSH) as isize)
        }
        WM_NOTIFY if dark() && l != 0 => {
            let item = &*(l as *const NMHDR);
            if item.code != NM_CUSTOMDRAW || class(item.hwndFrom) != "Button" {
                return None;
            }
            let item = &*(l as *const NMCUSTOMDRAW);
            (item.dwDrawStage == CDDS_PREPAINT && toggle(item)).then_some(CDRF_SKIPDEFAULT as isize)
        }
        _ => None,
    }
}
