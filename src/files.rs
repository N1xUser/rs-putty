//! Copies files with the SFTP and SCP protocols.
use crate::{
    Profile,
    console::sanitise,
    ssh::{self, Connection},
    transport::Front,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{
    StreamExt, future::BoxFuture, stream::FuturesOrdered, stream::FuturesUnordered,
};
use russh::{Channel, ChannelMsg, client::Msg};
pub use russh_sftp::protocol::SftpString;
use russh_sftp::{
    client::{RawSftpSession, error::Error, rawsession::SftpResult},
    protocol::{File as Entry, FileAttributes, OpenFlags, SftpHandle, StatusCode},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

const CHUNK: usize = 32768;
const WINDOW: usize = 64;

pub fn reason(e: &Error) -> String {
    match e {
        Error::Status(s) if !s.error_message.is_empty() => {
            sanitise(&s.error_message).to_lowercase()
        }
        Error::Status(s) => s.status_code.to_string().to_lowercase(),
        Error::UnexpectedBehavior(_) => "the connection was closed".into(),
        e => sanitise(&e.to_string()),
    }
}
fn eof(e: &Error) -> bool {
    matches!(e, Error::Status(s) if s.status_code == StatusCode::Eof)
}
pub fn clean(name: &[u8]) -> String {
    sanitise(&String::from_utf8_lossy(name)).replace(['\r', '\n'], "?")
}
fn seconds(t: std::io::Result<SystemTime>) -> u32 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as u32)
}

/// Progress line of one file.
pub struct Stats {
    name: String,
    size: u64,
    done: u64,
    start: Instant,
    last: Option<Instant>,
    length: usize,
    show: bool,
}
impl Stats {
    pub fn new(name: &str, size: u64, show: bool) -> Self {
        Self {
            name: name.into(),
            size,
            done: 0,
            start: Instant::now(),
            last: None,
            length: 0,
            show,
        }
    }
    fn add(&mut self, n: u64) {
        self.done += n;
        if !self.show || self.size == 0 {
            return;
        }
        let ended = self.done >= self.size;
        if !ended && self.last.is_some_and(|t| t.elapsed().as_secs() < 1) {
            return;
        }
        self.last = Some(Instant::now());
        let rate = self.done as f64 / self.start.elapsed().as_secs_f64().max(1.0);
        let left = (self.size.saturating_sub(self.done) as f64 / rate.max(1.0)) as u64;
        let line = format!(
            "{:<25.25} | {} kB | {:5.1} kB/s | ETA: {:02}:{:02}:{:02} | {:3}%",
            self.name,
            self.done >> 10,
            rate / 1024.0,
            left / 3600,
            left % 3600 / 60,
            left % 60,
            (self.done as u128 * 100 / self.size as u128).min(100)
        );
        print!("\r{line}{:1$}", "", self.length.saturating_sub(line.len()));
        self.length = line.len();
        if ended {
            println!();
            self.size = 0;
        }
        let _ = std::io::stdout().flush();
    }
}

// ------------------------------------------------------------- file names
/// Compares a name with a pattern of `*`, `?`, `[a-z]` and backslash escapes.
pub fn matches(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            // Consecutive stars mean the same as one and would only cost time
            (Some('*'), _) if p.get(1) == Some(&'*') => go(&p[1..], n),
            (Some('*'), _) => go(&p[1..], n) || !n.is_empty() && go(p, &n[1..]),
            (_, None) | (None, _) => false,
            (Some('?'), _) => go(&p[1..], &n[1..]),
            (Some('['), Some(c)) => {
                let not = p.get(1) == Some(&'^');
                let mut i = 1 + not as usize;
                let (mut found, mut first) = (false, true);
                loop {
                    let Some(&(mut from)) = p.get(i) else {
                        return false;
                    };
                    if from == ']' && !first {
                        break;
                    }
                    first = false;
                    if from == '\\' && p.len() > i + 1 {
                        i += 1;
                        from = p[i];
                    }
                    let mut to = from;
                    if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|c| *c != ']') {
                        to = p[i + 2];
                        i += 2;
                    }
                    found |= (from..=to).contains(c);
                    i += 1;
                }
                found != not && go(&p[i + 1..], &n[1..])
            }
            (Some('\\'), Some(c)) if p.len() > 1 => p[1] == *c && go(&p[2..], &n[1..]),
            (Some(a), Some(b)) => a == b && go(&p[1..], &n[1..]),
        }
    }
    let list = |s: &str| s.chars().collect::<Vec<_>>();
    go(&list(pattern), &list(name))
}
/// The plain name behind a pattern without wildcards.
pub fn unescape(pattern: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '*' | '?' | '[' | ']' => return None,
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
    Some(out)
}
/// Last component of a local path.
pub fn local_name(path: &str) -> &str {
    let path = path.rsplit(['/', '\\']).next().unwrap_or_default();
    match path.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => &path[2..],
        _ => path,
    }
}
pub fn remote_name(path: &[u8]) -> &[u8] {
    path.rsplit(|b| *b == b'/').next().unwrap_or_default()
}
/// Whether a name from the server is safe to use in a local directory.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', ':']) && !name.chars().all(|c| c == '.')
}
pub enum Local {
    Missing,
    File(String),
    Wildcard(Vec<String>),
}
/// Expands wildcards in the last component of a local path.
pub fn local_files(path: &str) -> Local {
    if Path::new(path).exists() {
        return Local::File(path.into());
    }
    let name = local_name(path);
    if !name.contains(['*', '?']) {
        return Local::Missing;
    }
    let dir = &path[..path.len() - name.len()];
    let pattern = name.to_lowercase().replace('[', "\\[");
    // In Windows "*.*" also covers names without an extension
    let pattern = if pattern == "*.*" { "*" } else { &pattern };
    let read = std::fs::read_dir(if dir.is_empty() { "." } else { dir });
    let mut found: Vec<String> = read
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| matches(pattern, &n.to_lowercase()))
        .map(|n| format!("{dir}{n}"))
        .collect();
    found.sort();
    if found.is_empty() {
        Local::Missing
    } else {
        Local::Wildcard(found)
    }
}
pub fn join_local(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir.ends_with(['/', '\\', ':']) {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}
fn list_local(dir: &str) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()?;
    names.sort();
    Ok(names)
}
fn set_times(file: &File, modified: u32, accessed: u32) -> std::io::Result<()> {
    let at = |s: u32| UNIX_EPOCH + Duration::from_secs(s.into());
    file.set_times(
        std::fs::FileTimes::new()
            .set_modified(at(modified))
            .set_accessed(at(accessed)),
    )
}

// ------------------------------------------------------------- connection
/// Connects for file transfers only: no shell and no forwarding.
pub async fn connect(p: &Profile, front: &Arc<dyn Front>) -> Result<Connection> {
    let mut p = p.clone();
    let o = &mut p.options;
    (o.x11, o.agent_forward, o.no_pty) = (false, false, true);
    o.tunnels.clear();
    crate::transport::prepare(&p, front).await?;
    ssh::connect(&p, front).await
}
type Wire = tokio::io::Join<Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>>;
/// Turns a channel into a stream, with its standard error on ours.
fn stream(ch: Channel<Msg>, early: Vec<ChannelMsg>) -> Wire {
    let (mut read, write) = ch.split();
    let writer = Box::new(Box::pin(write.make_writer()));
    let (mut feed, reader) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        // The channel closes when this half disappears
        let _write = write;
        let mut early = early.into_iter();
        loop {
            let message = match early.next() {
                Some(m) => Some(m),
                None => read.wait().await,
            };
            match message {
                Some(ChannelMsg::Data { data }) => {
                    if feed.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    eprint!("{}", sanitise(&String::from_utf8_lossy(&data)));
                }
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            }
        }
    });
    tokio::io::join(Box::new(reader), writer)
}
/// Runs a command, or a subsystem, on the server. `None` when it refuses.
async fn start(c: &Connection, command: &str, subsystem: bool) -> Result<Option<Wire>> {
    let mut ch = c.handle.channel_open_session().await?;
    if subsystem {
        ch.request_subsystem(true, command).await?;
    } else {
        ch.exec(true, command).await?;
    }
    let mut early = vec![];
    Ok(ssh::accepted(&mut ch, &mut early)
        .await?
        .then(|| stream(ch, early)))
}

// ------------------------------------------------------------- SFTP
pub struct Sftp {
    raw: RawSftpSession,
}
impl Sftp {
    /// Starts SFTP. With `fallback`, servers without the subsystem get the usual programs.
    pub async fn open(c: &Connection, fallback: bool) -> Result<Option<Self>> {
        let mut wire = start(c, "sftp", true).await?;
        if wire.is_none() && fallback {
            let command = "test -x /usr/lib/sftp-server && exec /usr/lib/sftp-server\n\
                 test -x /usr/local/lib/sftp-server && exec /usr/local/lib/sftp-server\n\
                 exec sftp-server";
            wire = start(c, command, false).await?;
        }
        let Some(wire) = wire else {
            return Ok(None);
        };
        let raw = RawSftpSession::new(wire);
        raw.set_timeout(60);
        raw.init()
            .await
            .map_err(|e| anyhow::anyhow!("unable to initialise SFTP: {}", reason(&e)))?;
        // A slow server is not an error, and a lost connection ends the requests
        raw.set_timeout(7 * 24 * 3600);
        Ok(Some(Self { raw }))
    }
    pub async fn realpath(&self, path: &SftpString) -> SftpResult<SftpString> {
        let name = self.raw.realpath(path.clone()).await?;
        Ok(name
            .files
            .into_iter()
            .next()
            .map(|f| f.filename)
            .unwrap_or_default())
    }
    pub async fn stat(&self, path: &SftpString) -> SftpResult<FileAttributes> {
        Ok(self.raw.stat(path.clone()).await?.attrs)
    }
    pub async fn is_dir(&self, path: &SftpString) -> bool {
        self.stat(path).await.is_ok_and(|a| a.file_type().is_dir())
    }
    pub async fn set_mode(&self, path: &SftpString, mode: u32) -> SftpResult<()> {
        let attrs = FileAttributes {
            permissions: Some(mode),
            ..FileAttributes::empty()
        };
        self.raw.setstat(path.clone(), attrs).await.map(drop)
    }
    pub async fn mkdir(&self, path: &SftpString) -> SftpResult<()> {
        let attrs = FileAttributes::empty();
        self.raw.mkdir(path.clone(), attrs).await.map(drop)
    }
    pub async fn rmdir(&self, path: &SftpString) -> SftpResult<()> {
        self.raw.rmdir(path.clone()).await.map(drop)
    }
    pub async fn remove(&self, path: &SftpString) -> SftpResult<()> {
        self.raw.remove(path.clone()).await.map(drop)
    }
    pub async fn rename(&self, from: &SftpString, to: &SftpString) -> SftpResult<()> {
        self.raw.rename(from.clone(), to.clone()).await.map(drop)
    }
    /// Entries of a directory in order, including "." and "..".
    pub async fn list(&self, path: &SftpString) -> SftpResult<Vec<Entry>> {
        let handle = self.raw.opendir(path.clone()).await?.handle;
        let mut out = vec![];
        let result = loop {
            match self.raw.readdir(handle.clone()).await {
                Ok(names) if names.files.is_empty() => break Ok(()),
                Ok(names) => out.extend(names.files),
                Err(e) if eof(&e) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let _ = self.raw.close(handle).await;
        result?;
        out.sort_by(|a, b| a.filename.cmp(&b.filename));
        Ok(out)
    }
    /// Entries that are safe to copy.
    async fn entries(&self, path: &SftpString) -> SftpResult<Vec<Entry>> {
        let mut list = self.list(path).await?;
        list.retain(|f| {
            let name = f.filename.to_string_lossy();
            if name == "." || name == ".." {
                return false;
            }
            let safe = safe_name(&name);
            if !safe {
                eprintln!(
                    "ignoring potentially dangerous server-supplied filename '{}'",
                    clean(&f.filename)
                );
            }
            safe
        });
        Ok(list)
    }
    async fn part(
        &self,
        handle: &SftpHandle,
        at: u64,
        len: usize,
    ) -> (u64, usize, SftpResult<Vec<u8>>) {
        let read = self.raw.read(handle.clone(), at, len as u32).await;
        (at, len, read.map(|d| d.data))
    }
    /// Writes a remote file to `file` from the given position on.
    async fn read_into(
        &self,
        handle: &SftpHandle,
        file: &mut File,
        mut next: u64,
        stats: &mut Stats,
    ) -> Result<()> {
        let mut queue = FuturesOrdered::new();
        let (mut window, mut ended) = (2, false);
        loop {
            while !ended && queue.len() < window {
                queue.push_back(self.part(handle, next, CHUNK));
                next += CHUNK as u64;
            }
            let Some((mut at, mut len, mut answer)) = queue.next().await else {
                return Ok(());
            };
            // Answers after the end of the file only matter if it grew meanwhile
            while !ended {
                let data = match answer {
                    Err(e) if eof(&e) => vec![],
                    Err(e) => bail!("error while reading: {}", reason(&e)),
                    Ok(data) => data,
                };
                if data.is_empty() {
                    ended = true;
                    break;
                }
                ensure!(data.len() <= len, "the server sent too much data");
                file.write_all(&data)
                    .context("error while writing local file")?;
                stats.add(data.len() as u64);
                if data.len() == len {
                    break;
                }
                // The rest of a short answer
                at += data.len() as u64;
                len -= data.len();
                answer = self.part(handle, at, len).await.2;
            }
            window = (window + 1).min(WINDOW);
        }
    }
    async fn write_from(
        &self,
        handle: &SftpHandle,
        file: &mut File,
        mut at: u64,
        stats: &mut Stats,
    ) -> Result<()> {
        let mut queue = FuturesUnordered::new();
        let mut ended = false;
        loop {
            while !ended && queue.len() < WINDOW {
                let mut data = vec![0; CHUNK];
                let n = file
                    .read(&mut data)
                    .context("error while reading local file")?;
                if n == 0 {
                    ended = true;
                    break;
                }
                data.truncate(n);
                let request = self.raw.write(handle.clone(), at, data);
                queue.push(async move { (n, request.await) });
                at += n as u64;
            }
            let Some((n, answer)) = queue.next().await else {
                return Ok(());
            };
            if let Err(e) = answer {
                bail!("error while writing: {}", reason(&e));
            }
            stats.add(n as u64);
        }
    }
    /// Downloads one file.
    pub async fn get(
        &self,
        remote: &SftpString,
        local: &str,
        restart: bool,
        times: bool,
        show: Option<&str>,
    ) -> Result<()> {
        let attrs = self
            .stat(remote)
            .await
            .unwrap_or_else(|_| FileAttributes::empty());
        let handle = self
            .raw
            .open(remote.clone(), OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|e| anyhow::anyhow!("{}: open for read: {}", clean(remote), reason(&e)))?
            .handle;
        let result = async {
            let mut at = 0;
            let mut file = if restart {
                std::fs::OpenOptions::new().write(true).open(local)
            } else {
                File::create(local)
            }
            .with_context(|| format!("local: unable to open {}", clean(local.as_bytes())))?;
            if restart {
                at = file.seek(SeekFrom::End(0))?;
                println!("reget: restarting at file position {at}");
            }
            if show.is_none() {
                println!(
                    "remote:{} => local:{}",
                    clean(remote),
                    clean(local.as_bytes())
                );
            }
            let name = clean(local_name(local).as_bytes());
            let mut stats = Stats::new(&name, attrs.size.unwrap_or(0), show == Some("yes"));
            self.read_into(&handle, &mut file, at, &mut stats).await?;
            if times && let (Some(m), Some(a)) = (attrs.mtime, attrs.atime) {
                set_times(&file, m, a)?;
            }
            Ok(())
        }
        .await;
        let _ = self.raw.close(handle).await;
        result
    }
    /// Uploads one file.
    pub async fn put(
        &self,
        local: &str,
        remote: &SftpString,
        restart: bool,
        times: bool,
        show: Option<&str>,
    ) -> Result<()> {
        let mut file =
            File::open(local).with_context(|| format!("local: unable to open {local}"))?;
        let meta = file.metadata()?;
        let flags = if restart {
            OpenFlags::WRITE
        } else {
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE
        };
        let handle = self
            .raw
            .open(remote.clone(), flags, FileAttributes::empty())
            .await
            .map_err(|e| anyhow::anyhow!("{}: open for write: {}", clean(remote), reason(&e)))?
            .handle;
        let result: Result<()> = async {
            let mut at = 0;
            if restart {
                let attrs = self.raw.fstat(handle.clone()).await;
                let attrs = attrs.map_err(|e| {
                    anyhow::anyhow!("read size of {}: {}", clean(remote), reason(&e))
                })?;
                at = attrs
                    .attrs
                    .size
                    .context("the server did not give the file size")?;
                println!("reput: restarting at file position {at}");
                file.seek(SeekFrom::Start(at))?;
            }
            if show.is_none() {
                println!("local:{local} => remote:{}", clean(remote));
            }
            let mut stats = Stats::new(local_name(local), meta.len(), show == Some("yes"));
            self.write_from(&handle, &mut file, at, &mut stats).await?;
            if times {
                let attrs = FileAttributes {
                    atime: Some(seconds(meta.accessed())),
                    mtime: Some(seconds(meta.modified())),
                    ..FileAttributes::empty()
                };
                self.raw
                    .fsetstat(handle.clone(), attrs)
                    .await
                    .map_err(|e| anyhow::anyhow!("unable to set the file times: {}", reason(&e)))?;
            }
            Ok(())
        }
        .await;
        let closed = self.raw.close(handle).await;
        result?;
        closed.map_err(|e| anyhow::anyhow!("error while closing: {}", reason(&e)))?;
        Ok(())
    }
    /// Downloads a file or, with `recurse`, a directory. Stops at the first error.
    pub fn get_tree<'a>(
        &'a self,
        remote: SftpString,
        local: String,
        recurse: bool,
        mut restart: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if !recurse || !self.is_dir(&remote).await {
                return self.get(&remote, &local, restart, false, None).await;
            }
            if !Path::new(&local).is_dir() {
                std::fs::create_dir(&local)
                    .with_context(|| format!("{local}: Cannot create directory"))?;
            }
            let list = self.entries(&remote).await.map_err(|e| {
                anyhow::anyhow!(
                    "{}: unable to open directory: {}",
                    clean(&remote),
                    reason(&e)
                )
            })?;
            let names: Vec<_> = list
                .iter()
                .map(|f| join_local(&local, &f.filename.to_string_lossy()))
                .collect();
            // Only the last file that exists can be incomplete
            let first = match restart {
                true => names.iter().take_while(|n| Path::new(n).exists()).count(),
                false => 0,
            };
            if first == 0 {
                restart = false;
            }
            for (f, name) in list.iter().zip(names).skip(first.saturating_sub(1)) {
                self.get_tree(remote.join(&f.filename), name, true, restart)
                    .await?;
                restart = false;
            }
            Ok(())
        })
    }
    pub fn put_tree<'a>(
        &'a self,
        local: String,
        remote: SftpString,
        recurse: bool,
        mut restart: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if !recurse || !Path::new(&local).is_dir() {
                return self.put(&local, &remote, restart, false, None).await;
            }
            if !self.is_dir(&remote).await {
                self.mkdir(&remote).await.map_err(|e| {
                    anyhow::anyhow!("{}: create directory: {}", clean(&remote), reason(&e))
                })?;
            }
            let names =
                list_local(&local).with_context(|| format!("{local}: unable to open directory"))?;
            let mut first = 0;
            while restart
                && first < names.len()
                && self.stat(&remote.join(&names[first])).await.is_ok()
            {
                first += 1;
            }
            if first == 0 {
                restart = false;
            }
            for name in names.iter().skip(first.saturating_sub(1)) {
                self.put_tree(join_local(&local, name), remote.join(name), true, restart)
                    .await?;
                restart = false;
            }
            Ok(())
        })
    }
}

// ------------------------------------------------------------- pscp
/// Options and error count of one run of pscp.
#[derive(Default)]
pub struct Copy {
    pub recursive: bool,
    pub preserve: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub unsafe_names: bool,
    /// The target must be a directory because there are several sources.
    pub into_dir: bool,
    pub errors: u32,
}
impl Copy {
    fn show(&self) -> Option<&'static str> {
        Some(if self.quiet { "no" } else { "yes" })
    }
    fn fail(&mut self, text: impl std::fmt::Display) {
        eprintln!("{text}");
        self.errors += 1;
    }
    fn check(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.fail(format!("{e:#}"));
        }
    }
    /// Files named by the sources, with the errors already reported.
    fn sources(&mut self, sources: &[String]) -> Vec<String> {
        let mut out = vec![];
        for source in sources {
            match local_files(source) {
                Local::File(f) => out.push(f),
                Local::Wildcard(list) => out.extend(list),
                Local::Missing => self.fail(format!("{source}: No such file or directory")),
            }
        }
        out.retain(|f| {
            let dir = Path::new(f).is_dir();
            if dir && !self.recursive {
                self.fail(format!("{f}: not a regular file"));
            }
            !dir || self.recursive
        });
        out
    }
    pub async fn upload(&mut self, s: &Sftp, sources: &[String], target: &str) -> Result<()> {
        let target = SftpString::from(target);
        let is_dir = s.is_dir(&target).await;
        ensure!(
            is_dir || !self.into_dir,
            "pscp: remote filespec {}: not a directory",
            clean(&target)
        );
        for source in self.sources(sources) {
            let name = local_name(&source);
            let name = match name {
                // The contents of the current directory
                "." | ".." | "" => String::new(),
                name => name.into(),
            };
            let to = if is_dir && !name.is_empty() {
                target.join(&name)
            } else {
                target.clone()
            };
            self.upload_tree(s, source, to).await;
        }
        Ok(())
    }
    fn upload_tree<'a>(
        &'a mut self,
        s: &'a Sftp,
        source: String,
        target: SftpString,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !Path::new(&source).is_dir() {
                if self.verbose {
                    eprintln!("Sending file {source}");
                }
                let sent = s
                    .put(&source, &target, false, self.preserve, self.show())
                    .await;
                self.check(sent.with_context(|| source.clone()));
                return;
            }
            if !s.is_dir(&target).await
                && let Err(e) = s.mkdir(&target).await
            {
                self.fail(format!(
                    "unable to create directory {}: {}",
                    clean(&target),
                    reason(&e)
                ));
                return;
            }
            match list_local(&source) {
                Ok(names) => {
                    for name in names {
                        self.upload_tree(s, join_local(&source, &name), target.join(&name))
                            .await;
                    }
                }
                Err(e) => self.fail(format!("{source}: unable to open directory: {e}")),
            }
        })
    }
    pub async fn download(&mut self, s: &Sftp, source: &str, target: &str) -> Result<()> {
        let is_dir = Path::new(target).is_dir();
        let mut found: Vec<SftpString> = vec![];
        if let Some(plain) = unescape(source) {
            found.push(plain.into());
        } else {
            let (dir, pattern) = match source.rsplit_once('/') {
                Some(("", name)) => ("/", name),
                Some(pair) => pair,
                None => (".", source),
            };
            let dir = unescape(dir).context("Multiple-level wildcards are not supported")?;
            let dir = SftpString::from(dir);
            let list = s.entries(&dir).await.map_err(|e| {
                anyhow::anyhow!("unable to open directory {}: {}", clean(&dir), reason(&e))
            })?;
            for f in list {
                if matches(pattern, &f.filename.to_string_lossy()) {
                    let relative = !source.contains('/');
                    found.push(if relative {
                        f.filename
                    } else {
                        dir.join(&f.filename)
                    });
                }
            }
            if found.is_empty() {
                self.fail(format!("pscp: wildcard '{pattern}' matched no files"));
            }
        }
        for remote in found {
            let mut to = target.to_string();
            if is_dir {
                let trimmed = remote.strip_suffix(b"/").unwrap_or(&remote);
                let name = String::from_utf8_lossy(remote_name(trimmed)).into_owned();
                ensure!(
                    safe_name(&name),
                    "security violation: remote host attempted to write to a '.' or '..' path!"
                );
                to = join_local(target, &name);
            }
            self.download_tree(s, remote, to).await;
        }
        Ok(())
    }
    fn download_tree<'a>(
        &'a mut self,
        s: &'a Sftp,
        remote: SftpString,
        local: String,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let attrs = match s.stat(&remote).await {
                Ok(attrs) => attrs,
                Err(e) => {
                    self.fail(format!(
                        "unable to identify {}: {}",
                        clean(&remote),
                        reason(&e)
                    ));
                    return;
                }
            };
            if !attrs.file_type().is_dir() {
                let got = s
                    .get(&remote, &local, false, self.preserve, self.show())
                    .await;
                self.check(got);
                return;
            }
            if !self.recursive {
                self.fail(format!("pscp: {}: is a directory", clean(&remote)));
                return;
            }
            let path = PathBuf::from(&local);
            if !path.is_dir()
                && let Err(e) = std::fs::create_dir(&path)
            {
                self.fail(format!("{local}: Cannot create directory: {e}"));
                return;
            }
            match s.entries(&remote).await {
                Ok(list) => {
                    for f in list {
                        let to = join_local(&local, &f.filename.to_string_lossy());
                        self.download_tree(s, remote.join(&f.filename), to).await;
                    }
                }
                Err(e) => self.fail(format!(
                    "pscp: unable to open directory {}: {}",
                    clean(&remote),
                    reason(&e)
                )),
            }
        })
    }
}

// ------------------------------------------------------------- SCP
/// The old protocol, for servers without SFTP.
pub struct Scp {
    wire: BufReader<Wire>,
}
impl Scp {
    pub async fn open(c: &Connection, command: &str) -> Result<Self> {
        let wire = start(c, command, false).await?;
        Ok(Self {
            wire: BufReader::new(wire.context("the server refused to run scp")?),
        })
    }
    /// Shows the output of a command.
    pub async fn listing(c: &Connection, command: &str) -> Result<()> {
        let mut wire = start(c, command, false)
            .await?
            .context("the server refused to run ls")?;
        let mut text = vec![];
        wire.read_to_end(&mut text).await?;
        print!("{}", sanitise(&String::from_utf8_lossy(&text)));
        Ok(())
    }
    async fn line(&mut self) -> Result<String> {
        let mut line = vec![];
        // A server cannot make us store an endless line
        (&mut self.wire)
            .take(65536)
            .read_until(b'\n', &mut line)
            .await?;
        ensure!(line.pop() == Some(b'\n'), "Lost connection");
        Ok(String::from_utf8_lossy(&line).into_owned())
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.wire.write_all(data).await?;
        Ok(self.wire.flush().await?)
    }
    /// Waits for an answer. `false` means that the server refused one file.
    async fn answer(&mut self, copy: &mut Copy) -> Result<bool> {
        match self.wire.read_u8().await.context("Lost connection")? {
            0 => Ok(true),
            code => {
                let text = sanitise(&self.line().await?);
                if code != 1 {
                    bail!(text);
                }
                copy.fail(text);
                Ok(false)
            }
        }
    }
    pub async fn upload(&mut self, copy: &mut Copy, sources: &[String]) -> Result<()> {
        ensure!(self.answer(copy).await?, "the server refused the target");
        for source in copy.sources(sources) {
            self.upload_tree(copy, source).await?;
        }
        Ok(())
    }
    fn upload_tree<'a>(
        &'a mut self,
        copy: &'a mut Copy,
        source: String,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let name = local_name(&source).to_string();
            let meta = match std::fs::metadata(&source) {
                Ok(meta) => meta,
                Err(e) => {
                    copy.fail(format!("{source}: Cannot open file: {e}"));
                    return Ok(());
                }
            };
            if copy.preserve {
                let (m, a) = (seconds(meta.modified()), seconds(meta.accessed()));
                self.send(format!("T{m} 0 {a} 0\n").as_bytes()).await?;
                if !self.answer(copy).await? {
                    return Ok(());
                }
            }
            if meta.is_dir() {
                let inside = matches!(name.as_str(), "" | "." | "..");
                if !inside {
                    self.send(format!("D0755 0 {name}\n").as_bytes()).await?;
                    if !self.answer(copy).await? {
                        return Ok(());
                    }
                }
                for name in list_local(&source)? {
                    self.upload_tree(copy, join_local(&source, &name)).await?;
                }
                if !inside {
                    self.send(b"E\n").await?;
                    self.answer(copy).await?;
                }
                return Ok(());
            }
            let mut file = match File::open(&source) {
                Ok(file) => file,
                Err(e) => {
                    copy.fail(format!("{source}: Cannot open file: {e}"));
                    return Ok(());
                }
            };
            let size = meta.len();
            self.send(format!("C0644 {size} {name}\n").as_bytes())
                .await?;
            if !self.answer(copy).await? {
                return Ok(());
            }
            let mut stats = Stats::new(&name, size, !copy.quiet);
            let mut left = size;
            let mut buf = vec![0; CHUNK];
            while left > 0 {
                let n = left.min(CHUNK as u64) as usize;
                file.read_exact(&mut buf[..n])
                    .with_context(|| format!("{source}: Read error"))?;
                self.wire.write_all(&buf[..n]).await?;
                left -= n as u64;
                stats.add(n as u64);
            }
            self.send(&[0]).await?;
            self.answer(copy).await?;
            Ok(())
        })
    }
    pub async fn download(&mut self, copy: &mut Copy, source: &str, target: &str) -> Result<()> {
        self.send(&[0]).await?;
        self.sink(copy, Some(source), target.into()).await
    }
    fn sink<'a>(
        &'a mut self,
        copy: &'a mut Copy,
        source: Option<&'a str>,
        target: String,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let is_dir = Path::new(&target).is_dir();
            let mut times = None;
            loop {
                let Ok(kind) = self.wire.read_u8().await else {
                    return Ok(());
                };
                let line = self.line().await?;
                match kind {
                    1 => {
                        copy.fail(sanitise(&line));
                        continue;
                    }
                    2 => bail!(sanitise(&line)),
                    b'E' => {
                        self.send(&[0]).await?;
                        return Ok(());
                    }
                    b'T' => {
                        let f: Vec<u32> = line.split(' ').filter_map(|n| n.parse().ok()).collect();
                        ensure!(f.len() == 4, "Protocol error: Illegal time format");
                        times = Some((f[0], f[2]));
                        self.send(&[0]).await?;
                        continue;
                    }
                    b'C' | b'D' => {}
                    _ => bail!("Protocol error: Expected control record"),
                }
                let mut fields = line.splitn(3, ' ');
                let _mode = fields.next();
                let size: u64 = fields
                    .next()
                    .and_then(|n| n.parse().ok())
                    .context("Protocol error: Illegal file descriptor format")?;
                let sent = fields.next().unwrap_or_default();
                let mut to = target.clone();
                if is_dir {
                    let mut name = local_name(sent).to_string();
                    if let Some(source) = source {
                        // Without wildcards there is only one name the server may use
                        let asked = String::from_utf8_lossy(remote_name(source.as_bytes()));
                        if name != asked && !copy.unsafe_names {
                            eprintln!(
                                "warning: remote host tried to write to a file called '{}'\n         \
                                 when we requested a file called '{asked}'.\n         \
                                 If this is a wildcard, consider using SFTP or the '-unsafe' option.",
                                clean(name.as_bytes())
                            );
                            name = asked.into_owned();
                        }
                    }
                    ensure!(
                        safe_name(&name),
                        "security violation: remote host attempted to write to a '.' or '..' path!"
                    );
                    to = join_local(&target, &name);
                }
                if kind == b'D' {
                    ensure!(
                        copy.recursive,
                        "security violation: remote host attempted to create a subdirectory in a \
                         non-recursive copy!"
                    );
                    if !Path::new(&to).is_dir() {
                        std::fs::create_dir(&to)
                            .with_context(|| format!("{to}: Cannot create directory"))?;
                    }
                    self.send(&[0]).await?;
                    self.sink(copy, None, to).await?;
                    times = None;
                    continue;
                }
                let mut file = match File::create(&to) {
                    Ok(file) => file,
                    Err(e) => {
                        let text = format!("{to}: Cannot create file: {e}");
                        self.send(format!("\x01scp: {text}\n").as_bytes()).await?;
                        copy.fail(text);
                        continue;
                    }
                };
                self.send(&[0]).await?;
                let mut stats = Stats::new(&clean(local_name(&to).as_bytes()), size, !copy.quiet);
                let mut left = size;
                let mut buf = vec![0; CHUNK];
                let mut failed = None;
                while left > 0 {
                    let n = left.min(CHUNK as u64) as usize;
                    let n = self.wire.read(&mut buf[..n]).await?;
                    ensure!(n > 0, "Lost connection");
                    left -= n as u64;
                    if failed.is_none() {
                        failed = file.write_all(&buf[..n]).err();
                        stats.add(n as u64);
                    }
                }
                if let Some((m, a)) = times.take() {
                    let _ = set_times(&file, m, a);
                }
                let accepted = self.answer(copy).await?;
                if let Some(e) = failed {
                    let text = format!("{to}: Write error: {e}");
                    self.send(format!("\x01scp: {text}\n").as_bytes()).await?;
                    copy.fail(text);
                } else if accepted {
                    self.send(&[0]).await?;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wildcards() {
        for (pattern, name, expected) in [
            ("*.txt", "a.txt", true),
            ("*.txt", "a.txtx", false),
            ("a?c", "abc", true),
            ("[a-c]x", "bx", true),
            ("[^a-c]x", "bx", false),
            ("[]]x", "]x", true),
            ("\\*x", "*x", true),
            ("\\*x", "ax", false),
            ("**a**b", "xxaxxb", true),
            ("[a", "a", false),
            ("", "", true),
        ] {
            assert_eq!(matches(pattern, name), expected, "{pattern} {name}");
        }
        assert_eq!(unescape("a\\*b").as_deref(), Some("a*b"));
        assert_eq!(unescape("a*b"), None);
    }
    #[test]
    fn names() {
        assert_eq!(local_name(r"C:\a\b.txt"), "b.txt");
        assert_eq!(local_name("c:x"), "x");
        assert_eq!(remote_name(b"/a/b"), b"b");
        for bad in ["..", ".", "...", "", "a/b", "a\\b", "x:y"] {
            assert!(!safe_name(bad), "{bad}");
        }
        assert!(safe_name(".profile"));
        assert_eq!(join_local("C:\\", "x"), "C:\\x");
        assert_eq!(join_local("d", "x"), "d\\x");
        assert_eq!(join_local("", "x"), "x");
    }
}
