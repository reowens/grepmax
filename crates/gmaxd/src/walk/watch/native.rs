//! What `@parcel/watcher` 2.6.0 delivers on Linux, built on `notify`'s
//! inotify backend: the crawl that picks the watched folders
//! (`unix/legacy.cc`), 1 non-recursive watch per folder and 1 more for each
//! folder that appears (`linux/InotifyBackend.cc`), the merging of events
//! by path (`Event.hh`'s `EventList`) and the shared debounce
//! (`Debounce.cc`: a delivery at most every 500 ms under a steady stream,
//! otherwise 50 ms after the last change, the first change after a quiet
//! spell at once). Parcel drops an inotify queue overflow without a word;
//! so does this.
//!
//! On macOS it is Parcel's FSEvents backend (`macos/FSEventsBackend.cc`):
//! 1 recursive stream on the root, started from now
//! (`kFSEventStreamEventIdSinceNow`) with file events, a 1 ms latency and
//! the ignored paths excluded, each record's flags read as Parcel reads
//! them, and a create, update or delete chosen from them as Parcel
//! chooses, with `stat` settling mixed flags.

use super::errors::WatchError;
use super::ignore::{NativeIgnore, NativeMatcher};
#[cfg(not(target_os = "macos"))]
use notify::event::{ModifyKind, RenameMode};
#[cfg(not(target_os = "macos"))]
use notify::{EventKind, EventKindMask, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(not(target_os = "macos"))]
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MIN_WAIT_MS: u64 = 50;
pub const MAX_WAIT_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParcelKind {
    Create,
    Update,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParcelEvent {
    pub path: String,
    pub kind: ParcelKind,
}

/// `EventList`: events keyed by path in byte order. A create after a delete
/// is an update; a create then a delete in one delivery cancels out.
#[derive(Default, Debug)]
pub struct EventList {
    events: BTreeMap<String, (bool, bool)>,
    error: Option<String>,
}

impl EventList {
    pub fn create(&mut self, path: &str) {
        let e = self.events.entry(path.to_string()).or_default();
        if e.1 {
            e.1 = false;
        } else {
            e.0 = true;
        }
    }

    pub fn update(&mut self, path: &str) {
        self.events.entry(path.to_string()).or_default();
    }

    pub fn remove(&mut self, path: &str) {
        self.events.entry(path.to_string()).or_default().1 = true;
    }

    pub fn error(&mut self, message: String) {
        self.error.get_or_insert(message);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.error.is_none()
    }

    /// `getEvents` and `clear`.
    pub fn take(&mut self) -> (Option<String>, Vec<ParcelEvent>) {
        let events = std::mem::take(&mut self.events)
            .into_iter()
            .filter(|(_, (created, deleted))| !(*created && *deleted))
            .map(|(path, (created, deleted))| ParcelEvent {
                path,
                kind: if created {
                    ParcelKind::Create
                } else if deleted {
                    ParcelKind::Delete
                } else {
                    ParcelKind::Update
                },
            })
            .collect();
        (self.error.take(), events)
    }
}

/// `Debounce`'s timing for one watcher.
#[derive(Default, Debug)]
pub struct Debounce {
    last_notify: Option<Instant>,
    waiting_until: Option<Instant>,
}

impl Debounce {
    /// `trigger` then `notifyIfReady`: true when the callbacks run now.
    pub fn trigger(&mut self, now: Instant) -> bool {
        if self.last_notify.is_none_or(|t| now.duration_since(t) > Duration::from_millis(MAX_WAIT_MS)) {
            self.last_notify = Some(now);
            self.waiting_until = None;
            true
        } else {
            self.waiting_until = Some(now + Duration::from_millis(MIN_WAIT_MS));
            false
        }
    }

    pub fn due(&self) -> Option<Instant> {
        self.waiting_until
    }

    /// The 50 ms wait ran out with no new change: true when it fires.
    pub fn fire_if_due(&mut self, now: Instant) -> bool {
        match self.waiting_until {
            Some(t) if t <= now => {
                self.waiting_until = None;
                self.last_notify = Some(now);
                true
            }
            _ => false,
        }
    }
}

/// One delivery to the subscription's owner, as Parcel's callback gets it.
#[derive(Debug, Clone)]
pub struct Delivery {
    pub generation: u64,
    pub error: Option<WatchError>,
    pub events: Vec<ParcelEvent>,
}

/// `strerror(errno)` for an I/O error, as Parcel's messages carry it.
pub fn strerror(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => unsafe { std::ffi::CStr::from_ptr(libc::strerror(code)) }.to_string_lossy().into_owned(),
        None => e.to_string(),
    }
}

#[cfg(not(target_os = "macos"))]
fn notify_strerror(e: &notify::Error) -> String {
    match &e.kind {
        notify::ErrorKind::Io(io) => strerror(io),
        notify::ErrorKind::PathNotFound => strerror(&std::io::Error::from_raw_os_error(libc::ENOENT)),
        notify::ErrorKind::MaxFilesWatch => strerror(&std::io::Error::from_raw_os_error(libc::ENOSPC)),
        other => format!("{other:?}"),
    }
}

/// `iterateDir`: every folder Parcel watches, the root first. Ignored paths
/// are skipped whole, symbolic links are not followed, a folder that cannot
/// be opened for lack of permission is left out, and any other failure
/// fails the crawl with `strerror`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn crawl(root: &str, matcher: &NativeMatcher, stop: Option<&AtomicBool>) -> Result<Vec<String>, WatchError> {
    let mut dirs = Vec::new();
    iterate(root, matcher, &mut dirs, stop)?;
    Ok(dirs)
}

/// `checkWatcher` (`macos/FSEventsBackend.cc`): FSEvents walks nothing, it
/// only needs the root to be a folder, failing with `strerror` of `stat`'s
/// error or of `ENOTDIR`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn check_root(root: &str) -> Result<Vec<String>, WatchError> {
    match std::fs::metadata(root) {
        Err(e) => Err(WatchError::message(strerror(&e))),
        Ok(m) if !m.is_dir() => Err(WatchError::message(strerror(&std::io::Error::from_raw_os_error(libc::ENOTDIR)))),
        Ok(_) => Ok(vec![root.to_string()]),
    }
}

/// The error a subscribe ends with when its watcher is stopped mid-way.
pub const SUBSCRIBE_STOPPED: &str = "subscribe stopped";

fn stopped(stop: Option<&AtomicBool>) -> Result<(), WatchError> {
    if stop.is_some_and(|s| s.load(Ordering::SeqCst)) { Err(WatchError::message(SUBSCRIBE_STOPPED)) } else { Ok(()) }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn iterate(dir: &str, matcher: &NativeMatcher, dirs: &mut Vec<String>, stop: Option<&AtomicBool>) -> Result<(), WatchError> {
    stopped(stop)?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
        Err(e) => return Err(WatchError::message(strerror(&e))),
    };
    dirs.push(dir.to_string());
    for entry in entries {
        let entry = entry.map_err(|e| WatchError::message(strerror(&e)))?;
        let full = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if matcher.is_ignored(&full) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            iterate(&full, matcher, dirs, stop)?;
        }
    }
    Ok(())
}

enum Msg {
    #[cfg(not(target_os = "macos"))]
    Raw(notify::Result<notify::Event>),
    /// macOS: 1 `FSEventsCallback`'s records, each path and its flags.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Records(Vec<(String, u32)>),
    Stop,
}

/// One attached subscription: its watcher thread and the folders it watches.
pub struct NativeWatch {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// macOS: the FSEvents stream and its run loop thread.
    #[cfg(target_os = "macos")]
    fsevents: Option<fsevents::FsStream>,
    pub watched: Arc<Mutex<BTreeSet<String>>>,
}

impl NativeWatch {
    /// `watcher.subscribe(root, callback, { ignore, backend: "inotify" })`;
    /// `stop` set mid-way ends it with [`SUBSCRIBE_STOPPED`].
    pub fn subscribe(
        root: &str,
        ignores: &[NativeIgnore],
        generation: u64,
        out: Sender<Delivery>,
        stop: Option<&AtomicBool>,
    ) -> Result<Self, WatchError> {
        let matcher = NativeMatcher::new(root, ignores);
        let (tx, rx) = channel();
        let real_root = if FSEVENTS { std::fs::canonicalize(root).map(|p| p.to_string_lossy().into_owned()).ok() } else { None };
        // macOS: 1 recursive stream on the root; the folders it covers join
        // `watched` as their creates arrive.
        #[cfg(target_os = "macos")]
        let (fs_stream, watched) = {
            let dirs = check_root(root)?;
            stopped(stop)?;
            let fs_stream = fsevents::FsStream::start(root, real_root.clone(), matcher.paths(), tx.clone())?;
            (fs_stream, dirs.into_iter().collect::<BTreeSet<String>>())
        };
        #[cfg(not(target_os = "macos"))]
        let (watcher, watched) = {
            let dirs = crawl(root, &matcher, stop)?;
            let handler_tx = tx.clone();
            let config = notify::Config::default().with_event_kinds(EventKindMask::CORE);
            let mut watcher = notify::RecommendedWatcher::new(
                move |event| {
                    let _ = handler_tx.send(Msg::Raw(event));
                },
                config,
            )
            .map_err(|e| WatchError::message(notify_strerror(&e)))?;
            let mut watched = BTreeSet::new();
            for dir in dirs {
                stopped(stop)?;
                watcher
                    .watch(Path::new(&dir), RecursiveMode::NonRecursive)
                    .map_err(|e| WatchError::message(format!("inotify_add_watch on '{dir}' failed: {}", notify_strerror(&e))))?;
                watched.insert(dir);
            }
            (watcher, watched)
        };
        let watched = Arc::new(Mutex::new(watched));
        let mut stream = Stream {
            real_root,
            tree: Default::default(),
            dead: false,
            root: root.to_string(),
            matcher,
            #[cfg(not(target_os = "macos"))]
            watcher,
            list: EventList::default(),
            debounce: Debounce::default(),
            watched: watched.clone(),
            generation,
            out,
        };
        let thread = std::thread::Builder::new()
            .name("gmaxd-watch".into())
            .spawn(move || stream.run(rx))
            .map_err(|e| WatchError::message(e.to_string()))?;
        Ok(NativeWatch {
            tx,
            thread: Some(thread),
            #[cfg(target_os = "macos")]
            fsevents: Some(fs_stream),
            watched,
        })
    }

    pub fn watched_count(&self) -> usize {
        self.watched.lock().map(|w| w.len()).unwrap_or(0)
    }

    /// `subscription.unsubscribe()`: stops the thread and drops every watch.
    pub fn unsubscribe(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        // The stream first, so no callback runs after the thread is gone.
        #[cfg(target_os = "macos")]
        drop(self.fsevents.take());
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for NativeWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// macOS: FSEvents, 1 recursive stream per subscription.
const FSEVENTS: bool = cfg!(target_os = "macos");

/// The `FSEventStreamEventFlags` bits Parcel reads.
mod flag {
    pub const MUST_SCAN_SUB_DIRS: u32 = 0x0000_0001;
    pub const USER_DROPPED: u32 = 0x0000_0002;
    pub const KERNEL_DROPPED: u32 = 0x0000_0004;
    pub const HISTORY_DONE: u32 = 0x0000_0010;
    pub const ITEM_CREATED: u32 = 0x0000_0100;
    pub const ITEM_REMOVED: u32 = 0x0000_0200;
    pub const ITEM_INODE_META_MOD: u32 = 0x0000_0400;
    pub const ITEM_RENAMED: u32 = 0x0000_0800;
    pub const ITEM_MODIFIED: u32 = 0x0000_1000;
    pub const ITEM_FINDER_INFO_MOD: u32 = 0x0000_2000;
    pub const ITEM_CHANGE_OWNER: u32 = 0x0000_4000;
    pub const ITEM_XATTR_MOD: u32 = 0x0000_8000;
}

/// The FSEvents flags Parcel reads from 1 record.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Flags {
    created: bool,
    removed: bool,
    modified: bool,
    renamed: bool,
}

impl Flags {
    /// `isCreated`, `isRemoved`, `isModified` (content, inode metadata,
    /// Finder info, owner or extended attributes) and `isRenamed`.
    fn from_raw(raw: u32) -> Self {
        use flag::*;
        let modified = ITEM_MODIFIED | ITEM_INODE_META_MOD | ITEM_FINDER_INFO_MOD | ITEM_CHANGE_OWNER | ITEM_XATTR_MOD;
        Flags {
            created: raw & ITEM_CREATED != 0,
            removed: raw & ITEM_REMOVED != 0,
            modified: raw & modified != 0,
            renamed: raw & ITEM_RENAMED != 0,
        }
    }
}

/// FSEvents reports real paths; a root reached through a symbolic link
/// (`/tmp`, `/var`) has its events reported under the spelling it was
/// subscribed with, as `notify` reported them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn reported_path(real_root: Option<&str>, root: &str, path: &str) -> String {
    match real_root.and_then(|real| path.strip_prefix(real)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{root}{rest}"),
        _ => path.to_string(),
    }
}

struct Stream {
    /// macOS: the root's real path, which `F_GETPATH` answers in.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    real_root: Option<String>,
    /// macOS: Parcel's `DirTree`, the paths seen so far and their mtimes.
    tree: BTreeMap<String, u64>,
    /// macOS: the root was deleted and the stream stopped.
    dead: bool,
    root: String,
    matcher: NativeMatcher,
    #[cfg(not(target_os = "macos"))]
    watcher: notify::RecommendedWatcher,
    list: EventList,
    debounce: Debounce,
    watched: Arc<Mutex<BTreeSet<String>>>,
    generation: u64,
    out: Sender<Delivery>,
}

impl Stream {
    fn run(&mut self, rx: Receiver<Msg>) {
        loop {
            let msg = match self.debounce.due() {
                Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Err(RecvTimeoutError::Disconnected) | Ok(Msg::Stop) => return,
                Err(RecvTimeoutError::Timeout) => {
                    if self.debounce.fire_if_due(Instant::now()) {
                        self.deliver();
                    }
                }
                #[cfg(not(target_os = "macos"))]
                Ok(Msg::Raw(first)) => {
                    // `handleEvents`: everything readable now, then 1 notify.
                    let mut touched = false;
                    let mut stop = false;
                    let mut next = Some(first);
                    while let Some(raw) = next.take() {
                        match raw {
                            Ok(event) => touched |= self.handle(event),
                            Err(e) => {
                                // A backend failure ends the stream, as
                                // Parcel's `notifyError` clears its callbacks.
                                let _ = self.out.send(Delivery {
                                    generation: self.generation,
                                    error: Some(WatchError::message(e.to_string())),
                                    events: Vec::new(),
                                });
                                return;
                            }
                        }
                        match rx.try_recv() {
                            Ok(Msg::Raw(r)) => next = Some(r),
                            Ok(Msg::Stop) => stop = true,
                            _ => {}
                        }
                    }
                    if stop {
                        return;
                    }
                    if touched && !self.list.is_empty() && self.debounce.trigger(Instant::now()) {
                        self.deliver();
                    }
                }
                Ok(Msg::Records(records)) => {
                    // `FSEventsCallback`, then its 1 notify.
                    if self.handle_fsevents(&records) && !self.list.is_empty() && self.debounce.trigger(Instant::now()) {
                        self.deliver();
                    }
                }
            }
        }
    }

    fn deliver(&mut self) {
        if self.list.is_empty() {
            return;
        }
        let (error, events) = self.list.take();
        let _ = self.out.send(Delivery { generation: self.generation, error: error.map(WatchError::message), events });
    }

    /// `FSEventsCallback` over 1 callback's records.
    fn handle_fsevents(&mut self, records: &[(String, u32)]) -> bool {
        let mut touched = false;
        for (path, raw) in records {
            if self.dead {
                return touched;
            }
            if raw & flag::MUST_SCAN_SUB_DIRS != 0 {
                touched = true;
                self.list.error(
                    if raw & flag::USER_DROPPED != 0 {
                        "Events were dropped by the FSEvents client. File system must be re-scanned."
                    } else if raw & flag::KERNEL_DROPPED != 0 {
                        "Events were dropped by the kernel. File system must be re-scanned."
                    } else {
                        "Too many events. File system must be re-scanned."
                    }
                    .to_string(),
                );
                continue;
            }
            if raw & flag::HISTORY_DONE != 0 {
                break;
            }
            touched |= self.fsevent(path, Flags::from_raw(*raw));
        }
        touched
    }

    /// 1 FSEvents record as Parcel reads it.
    fn fsevent(&mut self, path: &str, f: Flags) -> bool {
        use crate::sys::fs::MetadataExt;
        if !(f.created || f.removed || f.modified || f.renamed) || self.matcher.is_ignored(path) {
            return false;
        }
        let mtime = |m: &std::fs::Metadata| m.mtime() as u64 * 1_000_000_000 + m.mtime_nsec() as u64;
        if f.created && !(f.removed || f.modified || f.renamed) {
            self.tree.insert(path.to_string(), 0);
            self.fs_create(path);
        } else if f.removed && !(f.created || f.modified || f.renamed) {
            self.fs_remove(path);
        } else if f.modified && !(f.created || f.removed || f.renamed) {
            let Ok(meta) = std::fs::metadata(path) else { return false };
            let m = mtime(&meta);
            if self.tree.get(path).is_some_and(|&t| t == m && meta.mtime_nsec() != 0) {
                return false;
            }
            self.tree.insert(path.to_string(), m);
            self.list.update(path);
        } else {
            let meta = match std::fs::metadata(path) {
                Ok(meta) if self.path_exists(path) => meta,
                _ => {
                    self.fs_remove(path);
                    return true;
                }
            };
            let m = mtime(&meta);
            let entry = self.tree.get(path).copied();
            if entry.is_some_and(|t| t == m && meta.mtime_nsec() != 0) {
                return false;
            }
            self.tree.insert(path.to_string(), m);
            if f.modified && entry.is_some() {
                self.list.update(path);
            } else {
                self.fs_create(path);
            }
        }
        true
    }

    fn fs_create(&mut self, path: &str) {
        self.list.create(path);
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
            && let Ok(mut w) = self.watched.lock()
        {
            w.insert(path.to_string());
        }
    }

    fn fs_remove(&mut self, path: &str) {
        let below = format!("{path}/");
        self.tree.retain(|p, _| p != path && !p.starts_with(&below));
        if let Ok(mut w) = self.watched.lock() {
            w.retain(|p| p != path && !p.starts_with(&below));
        }
        self.list.remove(path);
        if path == self.root {
            self.dead = true;
        }
    }

    /// `pathExists`: `F_GETPATH` gives the path's real spelling, so a
    /// rename that changed only case reads as gone.
    #[cfg(target_os = "macos")]
    fn path_exists(&self, path: &str) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let real = match (&self.real_root, path.strip_prefix(&self.root)) {
            (Some(real), Some(rest)) => format!("{real}{rest}"),
            _ => path.to_string(),
        };
        let Ok(c) = std::ffi::CString::new(std::ffi::OsStr::new(path).as_bytes()) else { return false };
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_SYMLINK) };
        if fd == -1 {
            return false;
        }
        let mut buf = vec![0u8; libc::PATH_MAX as usize];
        let got = unsafe { libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) };
        unsafe { libc::close(fd) };
        if got == -1 {
            return false;
        }
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        buf[..len] == *real.as_bytes()
    }

    #[cfg(not(target_os = "macos"))]
    fn path_exists(&self, _path: &str) -> bool {
        true
    }

    /// `handleSubscription`: true when the event touched this watcher.
    #[cfg(not(target_os = "macos"))]
    fn handle(&mut self, event: notify::Event) -> bool {
        if event.need_rescan() {
            return false;
        }
        let Some(path) = event.paths.first().map(|p| p.to_string_lossy().into_owned()) else { return false };
        enum Op {
            Create,
            Update,
            Remove,
        }
        let op = match event.kind {
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => Op::Create,
            // IN_MOVED_FROM carries the rename cookie; IN_MOVE_SELF does not,
            // and Parcel heeds a self event only on the root.
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                if event.tracker().is_none() && path != self.root {
                    return false;
                }
                Op::Remove
            }
            EventKind::Modify(ModifyKind::Name(_)) => return false,
            EventKind::Modify(_) => Op::Update,
            EventKind::Remove(_) => Op::Remove,
            _ => return false,
        };
        if self.matcher.is_ignored(&path) {
            return false;
        }
        match op {
            Op::Create => {
                self.list.create(&path);
                let Ok(meta) = std::fs::symlink_metadata(&path) else { return false };
                if meta.is_dir() {
                    if self.watcher.watch(Path::new(&path), RecursiveMode::NonRecursive).is_err() {
                        return false;
                    }
                    if let Ok(mut w) = self.watched.lock() {
                        w.insert(path);
                    }
                }
                true
            }
            Op::Update => {
                self.list.update(&path);
                std::fs::metadata(&path).is_ok()
            }
            Op::Remove => {
                if let Ok(mut w) = self.watched.lock() {
                    w.remove(&path);
                }
                self.list.remove(&path);
                true
            }
        }
    }
}

/// macOS: the FSEvents stream Parcel's `startStream` creates, on its own
/// run loop thread. `notify` cannot start one from now, so it replayed
/// changes from before the subscribe that Parcel never reports.
#[cfg(target_os = "macos")]
mod fsevents {
    use super::{Msg, WatchError, reported_path};
    use objc2_core_foundation as cf;
    use objc2_core_services as fs;
    use std::ffi::{CStr, c_void};
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Sender, SyncSender, sync_channel};

    /// `kFSEventStreamEventIdSinceNow`.
    const SINCE_NOW: fs::FSEventStreamEventId = u64::MAX;
    /// Parcel's latency.
    const LATENCY: cf::CFTimeInterval = 0.001;
    /// How long the run loop runs before it looks at the stop flag again.
    const STOP_RECHECK_SECONDS: cf::CFTimeInterval = 0.5;
    /// Parcel's message when the stream does not start.
    const START_FAILED: &str = "Error starting FSEvents stream";

    /// What the callback needs: where records go and how paths are spelled.
    struct Context {
        tx: Sender<Msg>,
        root: String,
        real_root: Option<String>,
    }

    /// The stream's run loop, stopped from the thread that owns the stream.
    struct RunLoop(cf::CFRetained<cf::CFRunLoop>);

    // SAFETY: CFRunLoopStop and CFRunLoopWakeUp may be called from any
    // thread; nothing else is done with the run loop off its own thread.
    unsafe impl Send for RunLoop {}
    unsafe impl Sync for RunLoop {}

    pub struct FsStream {
        runloop: RunLoop,
        stopping: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FsStream {
        /// `startStream`: 1 path, from now, file events, the ignored paths
        /// excluded. Fails as Parcel does when the stream does not start.
        pub fn start(root: &str, real_root: Option<String>, exclusions: &[String], tx: Sender<Msg>) -> Result<Self, WatchError> {
            let stopping = Arc::new(AtomicBool::new(false));
            let (ready_tx, ready_rx) = sync_channel(1);
            let context = Context { tx, root: root.to_string(), real_root };
            let exclusions = exclusions.to_vec();
            let flag = stopping.clone();
            let thread = std::thread::Builder::new()
                .name("gmaxd-fsevents".into())
                .spawn(move || run(context, &exclusions, &flag, ready_tx))
                .map_err(|e| WatchError::message(e.to_string()))?;
            match ready_rx.recv() {
                Ok(Ok(runloop)) => Ok(FsStream { runloop, stopping, thread: Some(thread) }),
                _ => {
                    let _ = thread.join();
                    Err(WatchError::message(START_FAILED))
                }
            }
        }
    }

    impl Drop for FsStream {
        /// `stopStream`: the run loop ends, then its thread stops,
        /// invalidates and releases the stream.
        fn drop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            self.runloop.0.stop();
            self.runloop.0.wake_up();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn run(context: Context, exclusions: &[String], stopping: &AtomicBool, ready: SyncSender<Result<RunLoop, ()>>) {
        let paths = cf::CFArray::from_retained_objects(&[cf::CFString::from_str(&context.root)]);
        let excluded: Vec<cf::CFRetained<cf::CFString>> = exclusions.iter().map(|p| cf::CFString::from_str(p)).collect();
        let excluded = cf::CFArray::from_retained_objects(&excluded);
        // The stream only borrows the context; it is freed below, after
        // the stream is released and no callback can run.
        let info = Box::into_raw(Box::new(context));
        let mut stream_context = fs::FSEventStreamContext {
            version: 0,
            info: info.cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: every pointer is valid for the call; the context outlives
        // the stream.
        let stream = unsafe {
            fs::FSEventStreamCreate(
                None,
                Some(callback),
                &mut stream_context,
                paths.as_opaque(),
                SINCE_NOW,
                LATENCY,
                fs::kFSEventStreamCreateFlagFileEvents,
            )
        };
        let free = || drop(unsafe { Box::from_raw(info) });
        if stream.is_null() {
            free();
            let _ = ready.send(Err(()));
            return;
        }
        // SAFETY: `stream` was just created and is used on this thread only.
        let mode = unsafe { cf::kCFRunLoopDefaultMode };
        let (Some(runloop), Some(mode)) = (cf::CFRunLoop::current(), mode) else {
            unsafe { fs::FSEventStreamRelease(stream) };
            free();
            let _ = ready.send(Err(()));
            return;
        };
        let started = unsafe {
            fs::FSEventStreamSetExclusionPaths(stream, excluded.as_opaque());
            #[allow(deprecated)]
            fs::FSEventStreamScheduleWithRunLoop(stream, &runloop, mode);
            fs::FSEventStreamStart(stream)
        };
        if !started {
            unsafe {
                fs::FSEventStreamInvalidate(stream);
                fs::FSEventStreamRelease(stream);
            }
            free();
            let _ = ready.send(Err(()));
            return;
        }
        let _ = ready.send(Ok(RunLoop(runloop.clone())));
        // A stop that lands before the run loop runs is caught by the flag.
        while !stopping.load(Ordering::Acquire) {
            if cf::CFRunLoop::run_in_mode(Some(mode), STOP_RECHECK_SECONDS, false) == cf::CFRunLoopRunResult::Finished {
                break;
            }
        }
        unsafe {
            fs::FSEventStreamStop(stream);
            fs::FSEventStreamInvalidate(stream);
            fs::FSEventStreamRelease(stream);
        }
        free();
    }

    /// `FSEventsCallback`'s input: each path, spelled under the subscribed
    /// root, with its flags, sent to the watcher thread as 1 message.
    unsafe extern "C-unwind" fn callback(
        _stream: fs::ConstFSEventStreamRef,
        info: *mut c_void,
        count: usize,
        paths: NonNull<c_void>,
        flags: NonNull<fs::FSEventStreamEventFlags>,
        _ids: NonNull<fs::FSEventStreamEventId>,
    ) {
        // Never unwind into CoreServices.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `info` is the live context, and FSEvents passes
            // `count` C strings and `count` flags.
            let context = unsafe { &*(info as *const Context) };
            let paths = paths.as_ptr() as *const *const libc::c_char;
            let records = (0..count)
                .map(|i| {
                    let path = unsafe { CStr::from_ptr(*paths.add(i)) }.to_string_lossy();
                    let raw = unsafe { *flags.as_ptr().add(i) };
                    (reported_path(context.real_root.as_deref(), &context.root, &path), raw)
                })
                .collect();
            let _ = context.tx.send(Msg::Records(records));
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_merge_as_parcel_merges_them() {
        let mut list = EventList::default();
        list.create("/r/b");
        list.update("/r/b");
        list.remove("/r/a");
        list.create("/r/a");
        list.create("/r/c");
        list.remove("/r/c");
        list.update("/r/d");
        list.remove("/r/e");
        let (error, events) = list.take();
        assert!(error.is_none());
        let got: Vec<(&str, ParcelKind)> = events.iter().map(|e| (e.path.as_str(), e.kind)).collect();
        assert_eq!(
            got,
            vec![
                ("/r/a", ParcelKind::Update),
                ("/r/b", ParcelKind::Create),
                ("/r/d", ParcelKind::Update),
                ("/r/e", ParcelKind::Delete)
            ],
            "sorted by path; delete then create is an update; create then delete cancels"
        );
        assert_eq!(list.len(), 0);
        // Created, deleted and created again stays a create.
        list.create("/r/x");
        list.remove("/r/x");
        list.create("/r/x");
        assert_eq!(list.take().1, vec![ParcelEvent { path: "/r/x".into(), kind: ParcelKind::Create }]);
        // Paths sort by bytes, as std::map<std::string> does.
        list.update("/r/a/b");
        list.update("/r/a-b");
        list.update("/r/a");
        let order: Vec<String> = list.take().1.into_iter().map(|e| e.path).collect();
        assert_eq!(order, vec!["/r/a", "/r/a-b", "/r/a/b"]);
    }

    #[test]
    fn debounce_fires_at_once_then_settles_then_caps() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut d = Debounce::default();
        assert!(d.trigger(ms(0)), "the first change after quiet is delivered at once");
        assert!(!d.trigger(ms(10)));
        assert_eq!(d.due(), Some(ms(60)));
        assert!(!d.trigger(ms(40)), "a change inside the wait restarts it");
        assert!(!d.fire_if_due(ms(60)));
        assert!(d.fire_if_due(ms(90)), "50 ms after the last change");
        // A steady stream every 20 ms is delivered once 500 ms have passed.
        let mut fired = Vec::new();
        for i in 1..=40u64 {
            let now = 90 + i * 20;
            if d.fire_if_due(ms(now)) {
                fired.push(now);
            }
            if d.trigger(ms(now)) {
                fired.push(now);
            }
        }
        assert_eq!(fired, vec![610], "500 ms after the last delivery at 90");
    }

    #[test]
    fn the_fsevents_root_check_fails_as_parcel_does() {
        let dir = std::env::temp_dir().join(format!("gmaxd-native-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file"), "x").unwrap();
        let root = dir.to_string_lossy().into_owned();
        assert_eq!(check_root(&root).unwrap(), vec![root.clone()]);
        assert_eq!(check_root(&format!("{root}/missing")).unwrap_err().message, "No such file or directory");
        assert_eq!(check_root(&format!("{root}/file")).unwrap_err().message, "Not a directory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fsevents_flags_are_read_as_parcel_reads_them() {
        use flag::*;
        assert_eq!(Flags::from_raw(ITEM_CREATED | 0x0001_0000), Flags { created: true, ..Default::default() });
        for m in [ITEM_MODIFIED, ITEM_INODE_META_MOD, ITEM_FINDER_INFO_MOD, ITEM_CHANGE_OWNER, ITEM_XATTR_MOD] {
            assert_eq!(Flags::from_raw(m), Flags { modified: true, ..Default::default() }, "{m:#x}");
        }
        assert_eq!(Flags::from_raw(ITEM_REMOVED | ITEM_RENAMED), Flags { removed: true, renamed: true, ..Default::default() });
        // Is-file, is-dir, is-symlink, hard link and clone bits alone: Parcel skips the record.
        assert_eq!(Flags::from_raw(0x0001_0000 | 0x0002_0000 | 0x0004_0000 | 0x0010_0000 | 0x0020_0000 | 0x0040_0000), Flags::default());
    }

    #[test]
    fn fsevents_paths_keep_the_subscribed_spelling() {
        let real = Some("/private/tmp/r");
        assert_eq!(reported_path(real, "/tmp/r", "/private/tmp/r"), "/tmp/r");
        assert_eq!(reported_path(real, "/tmp/r", "/private/tmp/r/a/b.ts"), "/tmp/r/a/b.ts");
        assert_eq!(reported_path(real, "/tmp/r", "/private/tmp/rx/a"), "/private/tmp/rx/a", "a sibling is not under the root");
        assert_eq!(reported_path(real, "/tmp/r", "/"), "/", "a rescan notice above the root stays as reported");
        assert_eq!(reported_path(None, "/tmp/r", "/tmp/r/a"), "/tmp/r/a");
    }

    /// Parcel subscribes with `kFSEventStreamEventIdSinceNow`: a change made
    /// before the subscribe is never delivered.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_fsevents_stream_starts_from_now() {
        let dir = std::env::temp_dir().join(format!("gmaxd-native-now-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.ts"), "x").unwrap();
        let root = dir.to_string_lossy().into_owned();
        let (tx, rx) = channel();
        let watch = NativeWatch::subscribe(&root, &[], 3, tx, None).unwrap();
        std::fs::write(dir.join("new.ts"), "x").unwrap();
        let mut seen = Vec::new();
        let mut until = Instant::now() + Duration::from_secs(20);
        let mut settled = false;
        while Instant::now() < until {
            if let Ok(d) = rx.recv_timeout(Duration::from_millis(100)) {
                seen.extend(d.events);
            }
            if !settled && seen.iter().any(|e: &ParcelEvent| e.path == format!("{root}/new.ts")) {
                // Anything replayed would arrive with or right after it.
                settled = true;
                until = Instant::now() + Duration::from_secs(1);
            }
        }
        assert!(settled, "the change after the subscribe arrived: {seen:?}");
        assert!(!seen.iter().any(|e| e.path.ends_with("old.ts")), "nothing from before the subscribe: {seen:?}");
        watch.unsubscribe();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_watcher_ends_its_subscribe() {
        let dir = std::env::temp_dir().join(format!("gmaxd-native-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        let root = dir.to_string_lossy().into_owned();
        let stop = AtomicBool::new(true);
        let (tx, _rx) = channel();
        let err = NativeWatch::subscribe(&root, &[], 1, tx, Some(&stop)).err().expect("stopped");
        assert_eq!(err.message, SUBSCRIBE_STOPPED);
        stop.store(false, Ordering::SeqCst);
        let (tx, _rx) = channel();
        assert_eq!(NativeWatch::subscribe(&root, &[], 1, tx, Some(&stop)).unwrap().watched_count(), if FSEVENTS { 1 } else { 3 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subscribes_one_watch_per_folder_and_watches_new_folders() {
        let dir = std::env::temp_dir().join(format!("gmaxd-native-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/deep")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        let root = dir.to_string_lossy().into_owned();
        let ignores = vec![NativeIgnore::Glob("**/node_modules/**".into()), NativeIgnore::Glob("**/node_modules".into())];
        let (tx, rx) = channel();
        let watch = NativeWatch::subscribe(&root, &ignores, 7, tx, None).unwrap();
        let mut watched: Vec<String> = watch.watched.lock().unwrap().iter().cloned().collect();
        watched.sort();
        if FSEVENTS {
            assert_eq!(watched, vec![root.clone()], "FSEvents walks nothing at subscribe");
        } else {
            assert_eq!(watched, vec![root.clone(), format!("{root}/src"), format!("{root}/src/deep")]);
        }
        std::fs::create_dir(dir.join("new")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.join("new/a.ts"), "x").unwrap();
        std::fs::write(dir.join("node_modules/x/b.ts"), "x").unwrap();
        let mut seen = Vec::new();
        // fseventsd takes 0.4 to 5 s to deliver on a quiet Mac.
        let until = Instant::now() + Duration::from_secs(if FSEVENTS { 20 } else { 3 });
        while Instant::now() < until && !seen.iter().any(|e: &ParcelEvent| e.path.ends_with("new/a.ts")) {
            if let Ok(d) = rx.recv_timeout(Duration::from_millis(100)) {
                assert_eq!(d.generation, 7);
                seen.extend(d.events);
            }
        }
        assert!(seen.contains(&ParcelEvent { path: format!("{root}/new"), kind: ParcelKind::Create }), "{seen:?}");
        assert!(seen.iter().any(|e| e.path == format!("{root}/new/a.ts")), "the new folder got its watch: {seen:?}");
        assert!(!seen.iter().any(|e| e.path.contains("node_modules")), "ignored: {seen:?}");
        if FSEVENTS {
            let watched = watch.watched.lock().unwrap().clone();
            assert!(watched.contains(&root) && watched.contains(&format!("{root}/new")), "{watched:?}");
        } else {
            assert_eq!(watch.watched_count(), 4);
        }
        watch.unsubscribe();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
