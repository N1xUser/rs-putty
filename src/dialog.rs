#![allow(unsafe_op_in_unsafe_fn)]
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{Console::*, LibraryLoader::GetModuleHandleW},
    UI::{Controls::Dialogs::*, WindowsAndMessaging::*},
};
use zeroize::Zeroizing;

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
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
pub fn notify(title: &str, body: &str, error: bool) {
    unsafe {
        MessageBoxW(
            null_mut(),
            w(body).as_ptr(),
            w(title).as_ptr(),
            if error {
                MB_ICONERROR
            } else {
                MB_ICONINFORMATION
            },
        );
    }
}
pub fn add_key(list: &str) -> bool {
    let text =
        format!("Keys in the Windows OpenSSH agent\n\n{list}\n\nDo you want to add a private key?");
    unsafe {
        MessageBoxW(
            null_mut(),
            w(&text).as_ptr(),
            w("rs-pageant").as_ptr(),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}
pub fn file(save: bool) -> Option<String> {
    let mut buf = [0u16; 4096];
    let title = w(if save {
        "Save new OpenSSH Ed25519 key"
    } else {
        "Choose an OpenSSH private key"
    });
    let mut dlg = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        Flags: OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | if save { 0 } else { OFN_FILEMUSTEXIST },
        ..Default::default()
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut dlg)
        } else {
            GetOpenFileNameW(&mut dlg)
        }
    };
    if ok == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(
        &buf[..buf.iter().position(|n| *n == 0)?],
    ))
}
struct Prompt<'a> {
    text: &'a str,
    value: Zeroizing<String>,
}
unsafe extern "system" fn dialog(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, lp);
        let p = &*(lp as *const Prompt);
        SetWindowTextW(h, w("OpenSSH private key").as_ptr());
        for (class, text, id, x, y, width, height, style) in [
            ("STATIC", p.text, 101, 10, 8, 212, 13, 0),
            (
                "EDIT",
                "",
                102,
                10,
                24,
                212,
                15,
                WS_BORDER | WS_TABSTOP | (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
            ),
            (
                "BUTTON",
                "OK",
                IDOK,
                106,
                49,
                55,
                16,
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            ),
            ("BUTTON", "Cancel", IDCANCEL, 167, 49, 55, 16, WS_TABSTOP),
        ] {
            let mut r = RECT {
                left: x,
                top: y,
                right: width,
                bottom: height,
            };
            MapDialogRect(h, &mut r);
            let control = CreateWindowExW(
                0,
                w(class).as_ptr(),
                w(text).as_ptr(),
                style | WS_CHILD | WS_VISIBLE,
                r.left,
                r.top,
                r.right,
                r.bottom,
                h,
                id as HMENU,
                null_mut(),
                null(),
            );
            SendMessageW(
                control,
                WM_SETFONT,
                GetStockObject(DEFAULT_GUI_FONT) as usize,
                1,
            );
        }
        return 1;
    }
    if msg == WM_COMMAND {
        let id = (wp & 65535) as i32;
        if id == IDOK {
            let p = &mut *(GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Prompt);
            let mut buf = Zeroizing::new(vec![0u16; 32768]);
            let n = GetDlgItemTextW(h, 102, buf.as_mut_ptr(), buf.len() as i32);
            p.value = Zeroizing::new(String::from_utf16_lossy(&buf[..n as usize]));
        }
        if id == IDOK || id == IDCANCEL {
            EndDialog(h, id as isize);
            return 1;
        }
    }
    0
}
pub fn password(text: &str) -> Result<Zeroizing<String>> {
    #[repr(C, align(4))]
    struct Template {
        head: DLGTEMPLATE,
        tail: [u16; 3],
    }
    let t = Template {
        head: DLGTEMPLATE {
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_CENTER | DS_MODALFRAME) as u32,
            cx: 232,
            cy: 75,
            ..Default::default()
        },
        tail: [0; 3],
    };
    let mut p = Prompt {
        text,
        value: Zeroizing::default(),
    };
    let status = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            &t.head,
            null_mut(),
            Some(dialog),
            &mut p as *mut _ as isize,
        )
    };
    ensure!(status == IDOK as isize, "Operation cancelled.");
    Ok(p.value)
}
