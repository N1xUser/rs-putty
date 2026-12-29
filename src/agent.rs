//! The key agent: it keeps keys in memory and signs for other programs, with
//! the protocols of PuTTY's Pageant and of OpenSSH.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    DEFAULT_SESSION,
    dialog::{self, w},
    keygen::{self, UserKey},
    load_sessions, pipe,
};
use anyhow::{Context, Result, bail, ensure};
use signature::Signer;
use ssh_key::{
    Certificate, HashAlg, PrivateKey, PublicKey, Signature,
    encoding::{Decode, Decoder, Encode},
    private::KeypairData,
};
use std::{
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW, Memory::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};
use zeroize::Zeroizing;

const TITLE: &str = "RS-Pageant";
const FAILURE: u8 = 5;
const SUCCESS: u8 = 6;
const LIMIT: usize = 262144;
const COPY_ID: usize = 0x804E50BA;
const COPY_LIMIT: usize = 8192;
const ADD_PPK: &[u8] = b"add-ppk@putty.projects.tartarus.org";
const REENCRYPT: &[u8] = b"reencrypt@putty.projects.tartarus.org";
const REENCRYPT_ALL: &[u8] = b"reencrypt-all@putty.projects.tartarus.org";

struct Entry {
    public: PublicKey,
    certificate: Option<Certificate>,
    comment: String,
    /// Missing while the key waits for its passphrase.
    key: Option<PrivateKey>,
    /// The encrypted file, which allows forgetting the key again.
    file: Option<String>,
}
impl Entry {
    fn blob(&self) -> Vec<u8> {
        match &self.certificate {
            Some(c) => c.to_bytes(),
            None => self.public.to_bytes(),
        }
        .unwrap_or_default()
    }
}
#[derive(Default)]
pub struct Store {
    keys: Mutex<Vec<Entry>>,
    version: AtomicUsize,
}
fn put(out: &mut Vec<u8>, data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
}
fn take<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (len, rest) = data.split_first_chunk().context("Truncated request")?;
    let (head, rest) = rest
        .split_at_checked(u32::from_be_bytes(*len) as usize)
        .context("Truncated request")?;
    *data = rest;
    Ok(head)
}
impl Store {
    fn change<T>(&self, f: impl FnOnce(&mut Vec<Entry>) -> T) -> T {
        let result = f(&mut self.keys.lock().unwrap());
        self.version.fetch_add(1, Ordering::SeqCst);
        result
    }
    fn insert(&self, new: Entry) {
        self.change(|keys| {
            let blob = new.blob();
            match keys.iter_mut().find(|k| k.blob() == blob) {
                Some(old) => {
                    // A second copy only adds what the first one lacks
                    if new.key.is_some() {
                        old.key = new.key;
                    }
                    if new.file.is_some() {
                        old.file = new.file;
                    }
                }
                None => keys.push(new),
            }
        });
    }
    pub fn add(&self, k: UserKey, file: Option<String>) {
        self.insert(Entry {
            public: k.key.public_key().clone(),
            certificate: k.certificate,
            comment: k.key.comment().to_string(),
            key: Some(k.key),
            file,
        });
    }
    /// Adds a key that asks for its passphrase the first time it is used.
    fn add_encrypted(&self, text: String) -> Result<()> {
        let info = keygen::inspect_text(&text)?;
        ensure!(info.private, "The file does not hold a private key");
        if !info.encrypted {
            self.add(keygen::open_text(&text, "")?, None);
            return Ok(());
        }
        self.insert(Entry {
            public: info.public.context("Could not read the public key")?,
            certificate: info.certificate,
            comment: info.comment,
            key: None,
            file: Some(text),
        });
        Ok(())
    }
    /// Answers one request.
    pub fn handle(&self, message: &[u8]) -> Vec<u8> {
        self.answer(message).unwrap_or_else(|_| vec![FAILURE])
    }
    fn answer(&self, message: &[u8]) -> Result<Vec<u8>> {
        let (kind, mut m) = message.split_first().context("Empty request")?;
        match kind {
            11 => {
                let keys = self.keys.lock().unwrap();
                let mut out = vec![12];
                out.extend((keys.len() as u32).to_be_bytes());
                for k in keys.iter() {
                    put(&mut out, &k.blob());
                    put(&mut out, k.comment.as_bytes());
                }
                Ok(out)
            }
            13 => {
                let (blob, data) = (take(&mut m)?, take(&mut m)?);
                let flags = m.first_chunk().map_or(0, |f| u32::from_be_bytes(*f));
                let hash = match flags {
                    f if f & 4 != 0 => Some(HashAlg::Sha512),
                    f if f & 2 != 0 => Some(HashAlg::Sha256),
                    _ => None,
                };
                let key = self.unlocked(blob)?;
                let hash = key.algorithm().is_rsa().then_some(hash).flatten();
                let signed: Signature = match key.key_data() {
                    KeypairData::Rsa(pair) => (pair, hash).try_sign(data)?,
                    pair => pair.try_sign(data)?,
                };
                let mut out = vec![14];
                put(&mut out, &signed.encode_vec()?);
                Ok(out)
            }
            17 => {
                let mut d = Decoder::from_bytes(m)?;
                let data = KeypairData::decode(&mut d)?;
                let comment = String::decode(&mut d)?;
                let key = PrivateKey::new(data, comment)?;
                let certificate = None;
                self.add(UserKey { key, certificate }, None);
                Ok(vec![SUCCESS])
            }
            18 => {
                let blob = take(&mut m)?;
                let removed = self.change(|keys| {
                    let before = keys.len();
                    keys.retain(|k| k.blob() != blob);
                    before != keys.len()
                });
                ensure!(removed, "Unknown key");
                Ok(vec![SUCCESS])
            }
            19 => {
                self.change(|keys| keys.clear());
                Ok(vec![SUCCESS])
            }
            27 => match take(&mut m)? {
                b"query" => {
                    let mut out = vec![SUCCESS];
                    for name in [b"query", ADD_PPK, REENCRYPT, REENCRYPT_ALL] {
                        put(&mut out, name);
                    }
                    Ok(out)
                }
                ADD_PPK => {
                    let text = String::from_utf8(take(&mut m)?.to_vec())?;
                    // Extensions use another code to tell failure from ignorance
                    Ok(vec![if self.add_encrypted(text).is_ok() {
                        SUCCESS
                    } else {
                        28
                    }])
                }
                REENCRYPT => {
                    let blob = take(&mut m)?;
                    Ok(vec![if self.forget(|k| k.blob() == blob) > 0 {
                        SUCCESS
                    } else {
                        28
                    }])
                }
                REENCRYPT_ALL => {
                    self.forget(|_| true);
                    let left = self.keys.lock().unwrap();
                    let left = left.iter().filter(|k| k.key.is_some()).count() as u32;
                    let mut out = vec![SUCCESS];
                    out.extend(left.to_be_bytes());
                    Ok(out)
                }
                _ => bail!("Unknown extension"),
            },
            _ => bail!("Unknown request"),
        }
    }
    /// Drops the decrypted copy of the keys that can be decrypted again.
    fn forget(&self, wanted: impl Fn(&Entry) -> bool) -> usize {
        self.change(|keys| {
            let mut count = 0;
            for k in keys.iter_mut() {
                if wanted(k) && k.file.is_some() && k.key.take().is_some() {
                    count += 1;
                }
            }
            count
        })
    }
    fn unlocked(&self, blob: &[u8]) -> Result<PrivateKey> {
        let (text, name) = {
            let keys = self.keys.lock().unwrap();
            let k = keys
                .iter()
                .find(|k| k.blob() == blob || k.public.to_bytes().is_ok_and(|b| b == blob))
                .context("Unknown key")?;
            if let Some(key) = &k.key {
                return Ok(key.clone());
            }
            let text = k.file.clone().context("The key cannot be opened")?;
            (text, k.comment.clone())
        };
        let mut note = "";
        loop {
            let question = format!(
                "{note}A program wants to use this encrypted key. If you expected it, enter \
                 its passphrase: {name}"
            );
            let pass = dialog::password(null_mut(), TITLE, &question)?;
            if let Ok(k) = keygen::open_text(&text, &pass) {
                let key = k.key.clone();
                self.add(k, Some(text));
                return Ok(key);
            }
            note = "Wrong passphrase. ";
        }
    }
}

async fn client<S>(mut s: S, store: Arc<Store>) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let Ok(n) = s.read_u32().await else {
            return Ok(());
        };
        ensure!((1..=LIMIT).contains(&(n as usize)), "Invalid request");
        let mut message = Zeroizing::new(vec![0; n as usize]);
        s.read_exact(&mut message).await?;
        let store = store.clone();
        // A passphrase question must not stop the other programs
        let answer = tokio::task::spawn_blocking(move || store.handle(&message)).await?;
        s.write_u32(answer.len() as u32).await?;
        s.write_all(&answer).await?;
        s.flush().await?;
    }
}
fn pipe_name() -> String {
    pipe::name("pageant", "Pageant")
}
/// Serves the pipe that PuTTY and OpenSSH clients use.
fn serve_pipe(store: Arc<Store>) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let name = pipe_name();
    let mut waiting = {
        let _guard = runtime.enter();
        pipe::server(&name, true).context("Could not create the agent pipe")?
    };
    std::thread::spawn(move || {
        runtime.block_on(async {
            while waiting.connect().await.is_ok() {
                let Ok(next) = pipe::server(&name, false) else {
                    break;
                };
                let connected = std::mem::replace(&mut waiting, next);
                tokio::spawn(client(connected, store.clone()));
            }
        })
    });
    Ok(())
}

static STORE: Mutex<Option<Arc<Store>>> = Mutex::new(None);
fn store() -> Arc<Store> {
    STORE.lock().unwrap().get_or_insert_default().clone()
}
/// Answers a request placed by an older PuTTY tool in shared memory.
unsafe fn copy_data(data: &COPYDATASTRUCT) -> Result<()> {
    ensure!(data.dwData == COPY_ID, "Unknown message");
    let bytes = std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize);
    let name = std::ffi::CStr::from_bytes_until_nul(bytes)?;
    let map = OpenFileMappingA(FILE_MAP_ALL_ACCESS, 0, name.as_ptr() as *const u8);
    ensure!(!map.is_null(), std::io::Error::last_os_error());
    let result = (|| {
        ensure!(
            pipe::owned_by_user(map)?,
            "The request belongs to another user"
        );
        let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, 0);
        ensure!(!view.Value.is_null(), std::io::Error::last_os_error());
        let mut info = MEMORY_BASIC_INFORMATION::default();
        VirtualQuery(view.Value, &mut info, size_of_val(&info));
        let size = info.RegionSize.min(COPY_LIMIT);
        let shared = std::slice::from_raw_parts_mut(view.Value as *mut u8, size);
        let n = u32::from_be_bytes(shared[..4].try_into()?) as usize;
        let mut answer = if (1..=size - 4).contains(&n) {
            let request = Zeroizing::new(shared[4..4 + n].to_vec());
            store().handle(&request)
        } else {
            vec![FAILURE]
        };
        if answer.len() > size - 4 {
            answer = vec![FAILURE];
        }
        shared[..4].copy_from_slice(&(answer.len() as u32).to_be_bytes());
        shared[4..4 + answer.len()].copy_from_slice(&answer);
        UnmapViewOfFile(view);
        Ok(())
    })();
    CloseHandle(map);
    result
}
unsafe extern "system" fn classic(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_COPYDATA && lp != 0 {
        return copy_data(&*(lp as *const COPYDATASTRUCT)).is_ok() as isize;
    }
    DefWindowProcW(h, msg, wp, lp)
}
/// Creates the hidden window that older PuTTY tools look for.
fn serve_window() {
    std::thread::spawn(|| unsafe {
        let name = w("Pageant");
        let class = WNDCLASSW {
            lpfnWndProc: Some(classic),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            0,
            name.as_ptr(),
            name.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        let mut m = MSG::default();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&m);
        }
    });
}

/// Sends one request to the agent that is already running.
fn request(message: &[u8]) -> Result<Vec<u8>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut s = pipe::connect(&pipe_name())
            .await?
            .context("The agent does not answer")?;
        s.write_u32(message.len() as u32).await?;
        s.write_all(message).await?;
        let n = s.read_u32().await? as usize;
        ensure!(n <= LIMIT, "Invalid answer from the agent");
        let mut out = vec![0; n];
        s.read_exact(&mut out).await?;
        Ok(out)
    })
}
/// Loads a file into this process or into the agent that is already running.
fn load(
    owner: HWND,
    path: &str,
    encrypted: bool,
    known: &mut Vec<Zeroizing<String>>,
    running: bool,
) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("Could not open {path}"))?;
    let info = keygen::inspect_text(&text)?;
    ensure!(info.private, "\"{path}\" does not hold a private key");
    if encrypted && info.encrypted && info.public.is_some() {
        if !running {
            return store().add_encrypted(text);
        }
        let mut m = vec![27];
        put(&mut m, ADD_PPK);
        put(&mut m, text.as_bytes());
        ensure!(
            request(&m)?.first() == Some(&SUCCESS),
            "The running agent did not accept the encrypted key"
        );
        return Ok(());
    }
    let mut key = None;
    if info.encrypted {
        key = known.iter().find_map(|p| keygen::open_text(&text, p).ok());
        let name = if info.comment.is_empty() {
            path
        } else {
            &info.comment
        };
        let mut note = "";
        while key.is_none() {
            let label = format!("{note}Enter passphrase to load key: {name}");
            let pass = dialog::password(owner, TITLE, &label)?;
            key = keygen::open_text(&text, &pass).ok();
            if key.is_some() {
                known.push(pass);
            }
            note = "Wrong passphrase. ";
        }
    }
    let key = match key {
        Some(key) => key,
        None => keygen::open_text(&text, "")?,
    };
    if running {
        let mut m = Zeroizing::new(vec![17]);
        m.extend(key.key.key_data().encode_vec()?);
        put(&mut m, key.key.comment().to_string().as_bytes());
        ensure!(
            request(&m)?.first() == Some(&SUCCESS),
            "The running agent did not accept the key"
        );
    } else {
        store().add(key, info.encrypted.then_some(text));
    }
    Ok(())
}
fn add_file(owner: HWND, encrypted: bool) {
    let filters = [("PuTTY private key files", "*.ppk")];
    if let Some(path) = dialog::file(owner, false, "Select private key file", &filters)
        && let Err(e) = load(owner, &path, encrypted, &mut vec![], false)
        && e.to_string() != "Operation cancelled."
    {
        dialog::notify(owner, TITLE, &format!("{e:#}"), true);
    }
}
/// Starts one of the other programs of this folder.
fn start(program: &str, args: &[&str]) {
    let path = std::env::current_exe().unwrap_or_default();
    if let Err(e) = std::process::Command::new(path.with_file_name(program))
        .args(args)
        .spawn()
    {
        dialog::notify(
            null_mut(),
            TITLE,
            &format!("Could not start {program}: {e}"),
            true,
        );
    }
}

const LIST: i32 = 101;
const ADD: i32 = 102;
const ADD_ENCRYPTED: i32 = 103;
const LOCK: i32 = 104;
const REMOVE: i32 = 105;
const KIND: i32 = 106;
#[derive(Default)]
struct KeyList {
    shown: std::cell::Cell<usize>,
}
impl KeyList {
    fn fill(&self, h: HWND) {
        let store = store();
        self.shown.set(store.version.load(Ordering::SeqCst));
        let md5 = dialog::send(h, KIND, CB_GETCURSEL, 0, 0) == 1;
        dialog::send(h, LIST, LB_RESETCONTENT, 0, 0);
        for k in store.keys.lock().unwrap().iter() {
            let state = match (&k.key, &k.certificate) {
                (None, _) => "  (encrypted)",
                (_, Some(_)) => "  (with certificate)",
                _ => "",
            };
            let print = keygen::fingerprint(&k.public, md5);
            let line = format!("{print}  {}{state}", k.comment);
            dialog::add(h, LIST, LB_ADDSTRING, &line);
        }
    }
    fn selection(&self, h: HWND) -> Vec<Vec<u8>> {
        let store = store();
        let keys = store.keys.lock().unwrap();
        keys.iter()
            .enumerate()
            .filter(|(i, _)| dialog::send(h, LIST, LB_GETSEL, *i, 0) > 0)
            .map(|(_, k)| k.blob())
            .collect()
    }
}
impl dialog::Handler for KeyList {
    fn init(&self, h: HWND) {
        for name in ["SHA256", "MD5"] {
            dialog::add(h, KIND, CB_ADDSTRING, name);
        }
        dialog::send(h, KIND, CB_SETCURSEL, 0, 0);
        dialog::send(h, LIST, LB_SETHORIZONTALEXTENT, 1600, 0);
        self.fill(h);
        unsafe { SetTimer(h, 1, 400, None) };
    }
    fn command(&self, h: HWND, id: i32, code: u32) {
        let selected = self.selection(h);
        match id {
            IDOK | IDCANCEL => return dialog::close(h, 0),
            ADD => add_file(h, false),
            ADD_ENCRYPTED => add_file(h, true),
            LOCK => {
                let done = store().forget(|k| selected.contains(&k.blob()));
                if done == 0 {
                    let text = "Select a key that was loaded from an encrypted file.";
                    dialog::notify(h, TITLE, text, false);
                }
            }
            REMOVE => store().change(|keys| keys.retain(|k| !selected.contains(&k.blob()))),
            KIND if code == CBN_SELCHANGE => {}
            _ => return,
        }
        self.fill(h);
    }
    fn message(&self, h: HWND, msg: u32, _: usize, _: isize) -> Option<isize> {
        if msg == WM_DESTROY {
            LIST_WINDOW.store(0, Ordering::SeqCst);
        }
        if msg != WM_TIMER {
            return None;
        }
        // Another program can add or remove keys while the list is open
        if self.shown.get() != store().version.load(Ordering::SeqCst) {
            self.fill(h);
        }
        Some(0)
    }
}
static LIST_WINDOW: AtomicUsize = AtomicUsize::new(0);
unsafe fn show_list() {
    let old = LIST_WINDOW.load(Ordering::SeqCst) as HWND;
    if !old.is_null() {
        ShowWindow(old, SW_RESTORE);
        SetForegroundWindow(old);
        return;
    }
    let list = WS_BORDER | WS_TABSTOP | WS_VSCROLL | WS_HSCROLL;
    let list = list | (LBS_EXTENDEDSEL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32;
    let combo = WS_TABSTOP | CBS_DROPDOWNLIST as u32;
    use dialog::{button, item, label};
    let form = dialog::Form {
        title: "RS-Pageant Key List",
        size: [400, 206],
        items: vec![
            item("LISTBOX", "", LIST, [8, 8, 384, 140], list),
            label("&Fingerprint type:", 1, [8, 156, 60, 10]),
            item("COMBOBOX", "", KIND, [70, 154, 60, 60], combo),
            button("&Add Key", ADD, [8, 182, 54, 14]),
            button("Add Key (&encrypted)", ADD_ENCRYPTED, [66, 182, 88, 14]),
            button("Re-e&ncrypt", LOCK, [214, 182, 56, 14]),
            button("&Remove", REMOVE, [274, 182, 56, 14]),
            button("&Close", IDOK, [336, 182, 56, 14]),
        ],
    };
    let h = dialog::create(null_mut(), form, Box::<KeyList>::default());
    LIST_WINDOW.store(h as usize, Ordering::SeqCst);
    SetForegroundWindow(h);
}

const TRAY: u32 = WM_APP + 1;
const NEW: usize = 10;
const VIEW: usize = 11;
const ADD_KEY: usize = 12;
const ADD_KEY_ENCRYPTED: usize = 13;
const REMOVE_ALL: usize = 14;
const LOCK_ALL: usize = 15;
const ABOUT: usize = 16;
const EXIT: usize = 17;
const SESSIONS: usize = 1000;
unsafe fn tray(h: HWND, action: u32) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: h,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY,
        hIcon: LoadIconW(GetModuleHandleW(null()), 32512 as *const u16),
        ..Default::default()
    };
    if data.hIcon.is_null() {
        data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    for (i, c) in "RS-Pageant (SSH authentication agent)"
        .encode_utf16()
        .enumerate()
    {
        data.szTip[i] = c;
    }
    Shell_NotifyIconW(action, &data);
}
fn session_names() -> Vec<String> {
    let list = load_sessions().unwrap_or_default();
    list.into_keys().filter(|n| n != DEFAULT_SESSION).collect()
}
unsafe fn menu(h: HWND) {
    let menu = CreatePopupMenu();
    let saved = CreatePopupMenu();
    let names = session_names();
    for (i, name) in names.iter().enumerate() {
        let text = w(&name.replace('&', "&&"));
        AppendMenuW(saved, MF_STRING, SESSIONS + i, text.as_ptr());
    }
    if names.is_empty() {
        AppendMenuW(saved, MF_STRING | MF_GRAYED, 0, w("(No sessions)").as_ptr());
    }
    AppendMenuW(menu, MF_STRING, NEW, w("&New Session").as_ptr());
    AppendMenuW(
        menu,
        MF_POPUP,
        saved as usize,
        w("&Saved Sessions").as_ptr(),
    );
    for (id, text) in [
        (0, ""),
        (VIEW, "&View Keys"),
        (ADD_KEY, "Add &Key"),
        (ADD_KEY_ENCRYPTED, "Add key (&encrypted)"),
        (0, ""),
        (REMOVE_ALL, "Remove All Keys"),
        (LOCK_ALL, "Re-encrypt All Keys"),
        (0, ""),
        (ABOUT, "&About"),
        (0, ""),
        (EXIT, "E&xit"),
    ] {
        let kind = if id == 0 { MF_SEPARATOR } else { MF_STRING };
        AppendMenuW(menu, kind, id, w(text).as_ptr());
    }
    SetMenuDefaultItem(menu, VIEW as u32, 0);
    let mut at = POINT::default();
    GetCursorPos(&mut at);
    // Without the focus the menu would stay open after a click elsewhere
    SetForegroundWindow(h);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        at.x,
        at.y,
        0,
        h,
        null(),
    );
    DestroyMenu(menu);
    command(h, id as usize, &names);
}
unsafe fn command(h: HWND, id: usize, names: &[String]) {
    match id {
        NEW => start("rs-putty.exe", &[]),
        VIEW => show_list(),
        ADD_KEY => add_file(h, false),
        ADD_KEY_ENCRYPTED => add_file(h, true),
        REMOVE_ALL => store().change(|keys| keys.clear()),
        LOCK_ALL => {
            store().forget(|_| true);
        }
        ABOUT => {
            let text = format!(
                "RS-Pageant {}\n\nSSH authentication agent of RS-Putty.",
                crate::VERSION
            );
            dialog::notify(h, "About RS-Pageant", &text, false);
        }
        EXIT => {
            DestroyWindow(h);
        }
        id if id >= SESSIONS => {
            if let Some(name) = names.get(id - SESSIONS) {
                start("rs-putty.exe", &["-load", name]);
            }
        }
        _ => {}
    }
}
unsafe extern "system" fn main_window(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    static CREATED: AtomicUsize = AtomicUsize::new(0);
    match msg {
        WM_CREATE => {
            let name = w("TaskbarCreated");
            CREATED.store(
                RegisterWindowMessageW(name.as_ptr()) as usize,
                Ordering::SeqCst,
            );
            tray(h, NIM_ADD);
        }
        TRAY => match lp as u32 {
            WM_LBUTTONDBLCLK => show_list(),
            WM_RBUTTONUP => menu(h),
            _ => {}
        },
        WM_DESTROY => {
            tray(h, NIM_DELETE);
            PostQuitMessage(0);
        }
        // Explorer started again and lost the icon
        m if m != 0 && m as usize == CREATED.load(Ordering::SeqCst) => tray(h, NIM_ADD),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

const USAGE: &str = "rs-pageant [--encrypted] [--keylist] [--openssh-config file] [key files] [-c command [arguments]]";
/// Whether Pageant or a compatible agent has its window open.
pub fn running() -> bool {
    let name = w("Pageant");
    // SAFETY: the string lives during the call.
    unsafe { !FindWindowW(name.as_ptr(), name.as_ptr()).is_null() }
}
/// Runs the agent until the user closes it.
pub fn main() -> Result<()> {
    let (mut encrypted, mut list, mut config) = (false, false, None);
    let (mut files, mut then) = (vec![], None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.trim_start_matches('-') {
            _ if !arg.starts_with('-') => files.push(arg),
            "encrypted" | "no-decrypt" | "no_decrypt" => encrypted = true,
            "keylist" => list = true,
            "openssh-config" | "openssh_config" => {
                config = Some(args.next().context("Expected a file name")?);
            }
            // The agent pipe never accepts other users, so there is nothing to change
            "restrict-acl" | "restrict_acl" | "restrictacl" | "dark" | "light" => {}
            "c" => then = Some(args.by_ref().collect::<Vec<_>>()),
            "h" | "help" => {
                dialog::notify(null_mut(), TITLE, USAGE, false);
                return Ok(());
            }
            _ => bail!("Unknown option {arg}\n\n{USAGE}"),
        }
    }
    unsafe {
        crate::theme::update();
        let running = running();
        if let Some(path) = &config {
            // OpenSSH reads this file through an Include line
            let text = format!("IdentityAgent \"{}\"\r\n", pipe_name());
            std::fs::write(path, text).with_context(|| format!("Could not write {path}"))?;
        }
        if running && files.is_empty() && then.is_none() && config.is_none() {
            bail!("An SSH agent (Pageant or RS-Pageant) is already running");
        }
        if !running {
            serve_pipe(store())?;
            serve_window();
        }
        let mut known = vec![];
        for path in &files {
            if let Err(e) = load(null_mut(), path, encrypted, &mut known, running) {
                dialog::notify(null_mut(), TITLE, &format!("{path}\n\n{e:#}"), true);
            }
        }
        if let Some(command) = then {
            let (program, args) = command
                .split_first()
                .context("Expected a command after -c")?;
            std::process::Command::new(program)
                .args(args)
                .spawn()
                .with_context(|| format!("Could not start {program}"))?;
        }
        if running {
            return Ok(());
        }
        let class = w("rs-pageant");
        let info = WNDCLASSW {
            lpfnWndProc: Some(main_window),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&info);
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            info.hInstance,
            null(),
        );
        ensure!(!h.is_null(), "Could not create the window");
        if list {
            show_list();
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            let open = LIST_WINDOW.load(Ordering::SeqCst) as HWND;
            if open.is_null() || IsDialogMessageW(open, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::agent::client::AgentClient;
    use signature::Verifier;
    #[tokio::test]
    async fn protocol() -> Result<()> {
        let (a, b) = tokio::io::duplex(65536);
        let store = Arc::new(Store::default());
        tokio::spawn(client(b, store.clone()));
        let mut agent = AgentClient::connect(a);
        for (kind, bits) in [("ed25519", 0), ("rsa", 1024), ("ecdsa", 256)] {
            let mut key = keygen::generate(kind, bits)?;
            key.set_comment(kind);
            agent.add_identity(&key, &[]).await?;
            agent.add_identity(&key, &[]).await?;
            let list = agent.request_identities().await?;
            let data = key.public_key().key_data();
            assert!(list.iter().any(|i| i.public_key().key_data() == data));
            let mut m = vec![13];
            put(&mut m, &key.public_key().to_bytes()?);
            put(&mut m, b"data");
            m.extend(4u32.to_be_bytes());
            let answer = store.handle(&m);
            assert_eq!(answer[0], 14, "{kind}");
            let mut rest = &answer[1..];
            let signature = ssh_key::Signature::try_from(take(&mut rest)?)?;
            key.public_key().key_data().verify(b"data", &signature)?;
        }
        assert_eq!(agent.request_identities().await?.len(), 3);
        let first = store.keys.lock().unwrap()[0].public.clone();
        agent.remove_identity(&first).await?;
        assert_eq!(agent.request_identities().await?.len(), 2);
        // russh sends this request without its length, so it is made here
        assert_eq!(store.handle(&[19]), [SUCCESS]);
        assert!(agent.request_identities().await?.is_empty());
        for bad in [&[][..], &[200], &[13, 0, 0, 0, 9], &[17, 1]] {
            assert_eq!(store.handle(bad), [FAILURE]);
        }
        Ok(())
    }
    #[test]
    fn encrypted_keys_can_be_forgotten() -> Result<()> {
        let mut key = keygen::generate("ed25519", 0)?;
        key.set_comment("locked");
        let k = UserKey {
            key,
            certificate: None,
        };
        let o = keygen::PpkOptions {
            passes: 1,
            memory: 64,
            ..Default::default()
        };
        let text = keygen::to_ppk(&k, "secret", &o)?.to_string();
        let store = Store::default();
        let mut m = vec![27];
        put(&mut m, ADD_PPK);
        put(&mut m, text.as_bytes());
        assert_eq!(store.handle(&m), [SUCCESS]);
        assert!(store.keys.lock().unwrap()[0].key.is_none());
        store.add(keygen::open_text(&text, "secret")?, Some(text));
        assert_eq!(store.keys.lock().unwrap().len(), 1);
        assert_eq!(store.forget(|_| true), 1);
        assert!(store.keys.lock().unwrap()[0].key.is_none());
        Ok(())
    }
}
