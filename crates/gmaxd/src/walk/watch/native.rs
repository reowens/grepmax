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
//! 1 recursive stream on the root, the flags `notify` splits into separate
//! events folded back per path, and a create, update or delete chosen from
//! them as Parcel chooses, with `stat` settling mixed flags.

use super::errors::WatchError;
use super::ignore::{NativeIgnore, NativeMatcher};
use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, EventKindMask, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet};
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
pub fn crawl(root: &str, matcher: &NativeMatcher, stop: Option<&AtomicBool>) -> Result<Vec<String>, WatchError> {
    let mut dirs = Vec::new();
    iterate(root, matcher, &mut dirs, stop)?;
    Ok(dirs)
}

/// `checkWatcher` (`macos/FSEventsBackend.cc`): FSEvents walks nothing, it
/// only needs the root to be a folder, failing with `strerror` of `stat`'s
/// error or of `ENOTDIR`.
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
    Raw(notify::Result<notify::Event>),
    Stop,
}

/// One attached subscription: its watcher thread and the folders it watches.
pub struct NativeWatch {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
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
        let dirs = if FSEVENTS { check_root(root)? } else { crawl(root, &matcher, stop)? };
        let (tx, rx) = channel();
        let handler_tx = tx.clone();
        // Parcel's FSEvents stream latency is 1 ms; inotify ignores it.
        let config =
            notify::Config::default().with_event_kinds(EventKindMask::CORE).with_fsevent_latency(Duration::from_millis(1));
        let mut watcher = notify::RecommendedWatcher::new(
            move |event| {
                let _ = handler_tx.send(Msg::Raw(event));
            },
            config,
        )
        .map_err(|e| WatchError::message(notify_strerror(&e)))?;
        let mut watched = BTreeSet::new();
        let dirs = if FSEVENTS {
            // Every `watch` call rebuilds the FSEvents stream and loses what
            // happened meanwhile, so the root gets 1 recursive watch; the
            // folders it covers join `watched` as their creates arrive.
            stopped(stop)?;
            watcher.watch(Path::new(root), RecursiveMode::Recursive).map_err(|e| WatchError::message(notify_strerror(&e)))?;
            watched.extend(dirs);
            Vec::new()
        } else {
            dirs
        };
        for dir in dirs {
            stopped(stop)?;
            watcher
                .watch(Path::new(&dir), RecursiveMode::NonRecursive)
                .map_err(|e| WatchError::message(format!("inotify_add_watch on '{dir}' failed: {}", notify_strerror(&e))))?;
            watched.insert(dir);
        }
        let watched = Arc::new(Mutex::new(watched));
        let mut stream = Stream {
            real_root: if FSEVENTS { std::fs::canonicalize(root).map(|p| p.to_string_lossy().into_owned()).ok() } else { None },
            tree: Default::default(),
            dead: false,
            root: root.to_string(),
            matcher,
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
        Ok(NativeWatch { tx, thread: Some(thread), watched })
    }

    pub fn watched_count(&self) -> usize {
        self.watched.lock().map(|w| w.len()).unwrap_or(0)
    }

    /// `subscription.unsubscribe()`: stops the thread and drops every watch.
    pub fn unsubscribe(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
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

/// The FSEvents flags Parcel reads, gathered from `notify`'s split events.
#[derive(Default, Clone, Copy)]
struct Flags {
    created: bool,
    removed: bool,
    modified: bool,
    renamed: bool,
}

impl Flags {
    fn add(&mut self, kind: &EventKind) -> bool {
        match kind {
            EventKind::Create(_) => self.created = true,
            EventKind::Remove(_) => self.removed = true,
            EventKind::Modify(ModifyKind::Name(_)) => self.renamed = true,
            EventKind::Modify(_) => self.modified = true,
            _ => return false,
        }
        true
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
                Ok(Msg::Raw(first)) => {
                    // `handleEvents`: everything readable now, then 1 notify.
                    let mut touched = false;
                    let mut stop = false;
                    let mut next = Some(first);
                    let mut fsevents: Vec<notify::Event> = Vec::new();
                    while let Some(raw) = next.take() {
                        match raw {
                            Ok(event) if FSEVENTS => fsevents.push(event),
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
                            Err(_) => {}
                        }
                    }
                    if stop {
                        return;
                    }
                    touched |= self.handle_fsevents(fsevents);
                    if touched && !self.list.is_empty() && self.debounce.trigger(Instant::now()) {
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

    /// `FSEventsCallback` over 1 read of events: consecutive events on 1
    /// path are 1 FSEvents record whose flags `notify` split apart.
    fn handle_fsevents(&mut self, events: Vec<notify::Event>) -> bool {
        let mut touched = false;
        let mut current: Option<(String, Flags)> = None;
        for event in events {
            if self.dead {
                return touched;
            }
            if event.need_rescan() {
                touched = true;
                self.list.error(
                    match event.info() {
                        Some("rescan: user dropped") => "Events were dropped by the FSEvents client. File system must be re-scanned.",
                        Some("rescan: kernel dropped") => "Events were dropped by the kernel. File system must be re-scanned.",
                        _ => "Too many events. File system must be re-scanned.",
                    }
                    .to_string(),
                );
                continue;
            }
            let Some(path) = event.paths.first().map(|p| p.to_string_lossy().into_owned()) else { continue };
            if current.as_ref().is_some_and(|(p, _)| *p != path)
                && let Some((p, flags)) = current.take()
            {
                touched |= self.fsevent(&p, flags);
            }
            let (_, flags) = current.get_or_insert_with(|| (path, Flags::default()));
            flags.add(&event.kind);
        }
        if let Some((p, flags)) = current.filter(|_| !self.dead) {
            touched |= self.fsevent(&p, flags);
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
