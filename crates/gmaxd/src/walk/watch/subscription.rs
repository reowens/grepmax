//! `WatcherSubscription` from `src/lib/index/watcher-core.ts` and
//! `subscribeWithNativeExclusions` from `watcher-ignore.ts`, on the Linux
//! path. Node's promises become a state machine its owner drives: the owner
//! calls [`WatcherSubscription::update`], hands each [`Delivery`] to
//! [`WatcherSubscription::on_delivery`], calls
//! [`WatcherSubscription::poll_timers`] at [`WatcherSubscription::next_deadline`],
//! and acts on the [`Signal`]s that come back (Node's callbacks).

use super::super::node_path::{is_path_within, join};
use super::super::policy::{DirStatus, ProjectFilePolicy};
use super::super::walker::{WalkState, walk, walk_directories};
use super::errors::{WatchError, is_event_gap, vanished_subscribe_path};
use super::ignore::{
    NativeIgnore, Platform, WATCHER_IGNORE_GLOBS, read_native_watcher_ignores, verify_native_watcher_ignores,
    watcher_ignore_identity,
};
use super::native::{Delivery, NativeWatch, ParcelEvent, ParcelKind};
use super::recovery::WatcherRecoveryTracker;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// A folder removed during the crawl fails the whole subscribe; the next
/// crawl usually passes.
pub const VANISHED_PATH_RETRY_DELAYS_MS: [u64; 3] = [2_000, 4_000, 8_000];
/// New folders that already hold a subfolder share 1 re-subscribe.
pub const NEW_FOLDER_RESUBSCRIBE_DELAY_MS: u64 = 5 * 60_000;
pub const NEW_FOLDERS_UNWATCHED: &str = "new folders wait for a re-subscribe";
/// Parcel drops IN_Q_OVERFLOW; a delivery this large is the nearest signal.
pub const POSSIBLE_OVERFLOW_EVENT_COUNT: usize = 4_096;

/// Node's subscription callbacks.
#[derive(Debug, Clone)]
pub enum Signal {
    /// `onError`: every backend error, before it is classified.
    Error(WatchError),
    /// `onGap`: events were dropped; a rescan covers them.
    Gap(WatchError),
    /// `onTerminal`: the stream may be dead.
    Terminal(WatchError),
    /// `onEvents`.
    Events(Vec<ParcelEvent>),
    /// `onRetry(err, vanished, delayMs)`.
    Retry { error: WatchError, vanished: String, delay_ms: u64 },
    /// `newFolders.onResubscribeDue`.
    ResubscribeDue,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateState {
    /// The update finished (attached, skipped, or abandoned).
    Done,
    /// A subscribe failed on a vanished folder and runs again later.
    Waiting,
}

struct PendingRetry {
    /// Index into the retry delays of the next failure's delay.
    next_delay: usize,
    at: Instant,
    generation: u64,
    ignores: Vec<NativeIgnore>,
}

pub struct Attached {
    pub watch: NativeWatch,
    /// The ignore set Parcel attached with.
    pub policy: String,
    /// The ignore set policy asked for.
    pub wanted: String,
}

pub struct WatcherSubscription<'s> {
    /// The watcher's stop flag: a subscribe in progress ends when it is set.
    stop: Option<&'s AtomicBool>,
    root: String,
    out: Sender<Delivery>,
    platform: Platform,
    subscription: Option<NativeWatch>,
    wanted: String,
    generation: u64,
    retired: bool,
    terminal_failure: bool,
    resubscribe_at: Option<Instant>,
    resubscribe_wanted: bool,
    force_next: bool,
    retry: Option<PendingRetry>,
    /// An `update()` queued behind a retrying one.
    update_queued: bool,
    pub recovery: WatcherRecoveryTracker,
    /// Test hook: errors the next subscribes fail with.
    #[cfg(test)]
    pub fail_next: Vec<WatchError>,
    #[cfg(test)]
    pub subscribes: usize,
}

impl<'s> WatcherSubscription<'s> {
    pub fn new(root: &str, out: Sender<Delivery>) -> Self {
        WatcherSubscription {
            stop: None,
            root: root.to_string(),
            out,
            platform: Platform::current(),
            subscription: None,
            wanted: String::new(),
            generation: 0,
            retired: false,
            terminal_failure: false,
            resubscribe_at: None,
            resubscribe_wanted: false,
            force_next: false,
            retry: None,
            update_queued: false,
            recovery: WatcherRecoveryTracker::default(),
            #[cfg(test)]
            fail_next: Vec::new(),
            #[cfg(test)]
            subscribes: 0,
        }
    }

    pub fn with_stop(mut self, stop: &'s AtomicBool) -> Self {
        self.stop = Some(stop);
        self
    }

    pub fn failed(&self) -> bool {
        self.terminal_failure
    }

    pub fn coverage_gap(&self) -> Option<&'static str> {
        self.resubscribe_wanted.then_some(NEW_FOLDERS_UNWATCHED)
    }

    /// An update is in flight (a vanished-folder retry is waiting).
    pub fn busy(&self) -> bool {
        self.retry.is_some()
    }

    pub fn watched_count(&self) -> usize {
        self.subscription.as_ref().map_or(0, |s| s.watched_count())
    }

    fn linux(&self) -> bool {
        self.platform == Platform::Linux
    }

    fn live(&self) -> bool {
        !self.retired
    }

    pub fn retire(&mut self) {
        self.retired = true;
        self.generation += 1;
        self.retry = None;
        self.resubscribe_at = None;
    }

    pub fn detach(&mut self) {
        if let Some(s) = self.subscription.take() {
            s.unsubscribe();
        }
        self.recovery.detached();
    }

    /// `update()`: serialized; one queued behind a retrying update runs
    /// when that one settles.
    pub fn update(&mut self, now: Instant, signals: &mut Vec<Signal>) -> Result<UpdateState, WatchError> {
        if self.retry.is_some() {
            self.update_queued = true;
            return Ok(UpdateState::Waiting);
        }
        self.update_now(now, signals)
    }

    fn update_now(&mut self, now: Instant, signals: &mut Vec<Signal>) -> Result<UpdateState, WatchError> {
        let force = std::mem::take(&mut self.force_next);
        if !self.live() {
            return Ok(UpdateState::Done);
        }
        let ignores = read_native_watcher_ignores(&self.root, self.platform);
        if !self.live()
            || (!force
                && self.subscription.is_some()
                && !self.terminal_failure
                && self.wanted == watcher_ignore_identity(&ignores))
        {
            return Ok(UpdateState::Done);
        }
        self.generation += 1;
        self.terminal_failure = false;
        self.detach();
        self.attempt(now, 0, self.generation, ignores, signals)
    }

    /// One pass of `subscribe`'s retry loop.
    fn attempt(
        &mut self,
        now: Instant,
        next_delay: usize,
        generation: u64,
        ignores: Vec<NativeIgnore>,
        signals: &mut Vec<Signal>,
    ) -> Result<UpdateState, WatchError> {
        let current = |s: &Self| generation == s.generation && s.live();
        match self.subscribe_with_native_exclusions(&ignores, generation) {
            Ok(attached) => {
                if !current(self) {
                    attached.watch.unsubscribe();
                    return Ok(UpdateState::Done);
                }
                self.subscription = Some(attached.watch);
                self.wanted = attached.wanted;
                self.resubscribe_wanted = false;
                self.resubscribe_at = None;
                self.recovery.attached(&attached.policy);
                Ok(UpdateState::Done)
            }
            Err(err) => {
                let Some(&delay_ms) = VANISHED_PATH_RETRY_DELAYS_MS.get(next_delay) else { return Err(err) };
                if !current(self) {
                    return Err(err);
                }
                let Some(vanished) = self.vanished_path(&err) else { return Err(err) };
                signals.push(Signal::Retry { error: err, vanished, delay_ms });
                self.retry = Some(PendingRetry {
                    next_delay: next_delay + 1,
                    at: now + Duration::from_millis(delay_ms),
                    generation,
                    ignores,
                });
                Ok(UpdateState::Waiting)
            }
        }
    }

    /// `vanishedPath`: a crawl that names no path counts only while the
    /// root is still a folder.
    fn vanished_path(&self, err: &WatchError) -> Option<String> {
        match vanished_subscribe_path(err, &self.root) {
            Some(v) if v.is_empty() => std::fs::metadata(&self.root).is_ok_and(|m| m.is_dir()).then(String::new),
            other => other,
        }
    }

    fn native_subscribe(&mut self, ignores: &[NativeIgnore], generation: u64) -> Result<NativeWatch, WatchError> {
        #[cfg(test)]
        {
            self.subscribes += 1;
            if !self.fail_next.is_empty() {
                return Err(self.fail_next.remove(0));
            }
        }
        NativeWatch::subscribe(&self.root, ignores, generation, self.out.clone(), self.stop)
    }

    /// `subscribeWithNativeExclusions`: attach, verify the ignore set
    /// against policy read again, and after 2 mismatches fall back to the
    /// default globs.
    fn subscribe_with_native_exclusions(&mut self, initial: &[NativeIgnore], generation: u64) -> Result<Attached, WatchError> {
        let mut ignores = initial.to_vec();
        for _ in 0..2 {
            let watch = self.native_subscribe(&ignores, generation)?;
            let verified = verify_native_watcher_ignores(&self.root, &ignores, self.platform);
            let policy = watcher_ignore_identity(&ignores);
            if policy == watcher_ignore_identity(&verified) {
                return Ok(Attached { watch, wanted: policy.clone(), policy });
            }
            watch.unsubscribe();
            ignores = verified;
        }
        let fallback: Vec<NativeIgnore> = WATCHER_IGNORE_GLOBS.iter().map(|g| NativeIgnore::from_string(g.clone())).collect();
        Ok(Attached {
            watch: self.native_subscribe(&fallback, generation)?,
            policy: watcher_ignore_identity(&fallback),
            wanted: watcher_ignore_identity(&ignores),
        })
    }

    /// When the next timer (a retry or the re-subscribe) is due.
    pub fn next_deadline(&self) -> Option<Instant> {
        [self.retry.as_ref().map(|r| r.at), self.resubscribe_at].into_iter().flatten().min()
    }

    /// Run the timers that are due. A retry's outcome comes back as the
    /// update's result; `Err` is the update failing.
    pub fn poll_timers(&mut self, now: Instant, signals: &mut Vec<Signal>) -> Result<Option<UpdateState>, WatchError> {
        if self.resubscribe_at.is_some_and(|t| t <= now) {
            self.resubscribe_at = None;
            if self.subscription.is_none() || self.terminal_failure {
                self.resubscribe_wanted = false;
            }
            if self.live() && self.resubscribe_wanted {
                self.force_next = true;
                signals.push(Signal::ResubscribeDue);
            }
        }
        let Some(retry) = self.retry.take_if(|r| r.at <= now) else { return Ok(None) };
        let result = if retry.generation == self.generation && self.live() {
            self.attempt(now, retry.next_delay, retry.generation, retry.ignores, signals)
        } else {
            Ok(UpdateState::Done)
        };
        if self.retry.is_none() && std::mem::take(&mut self.update_queued) {
            return self.update_now(now, signals).map(Some);
        }
        result.map(Some)
    }

    fn deliver_error(&mut self, err: WatchError, signals: &mut Vec<Signal>) {
        self.recovery.error(&err);
        signals.push(Signal::Error(err.clone()));
        if is_event_gap(&err) {
            signals.push(Signal::Gap(err));
        } else {
            self.terminal_failure = true;
            signals.push(Signal::Terminal(err));
        }
    }

    fn request_resubscribe(&mut self, now: Instant) {
        if self.subscription.is_none() || self.terminal_failure {
            return;
        }
        self.resubscribe_wanted = true;
        if self.resubscribe_at.is_some() || self.force_next {
            return;
        }
        self.resubscribe_at = Some(now + Duration::from_millis(NEW_FOLDER_RESUBSCRIBE_DELAY_MS));
    }

    /// The subscribe callback.
    pub fn on_delivery(&mut self, delivery: Delivery, policy: &ProjectFilePolicy, now: Instant, signals: &mut Vec<Signal>) {
        if delivery.generation != self.generation || !self.live() {
            return;
        }
        if let Some(err) = delivery.error {
            self.deliver_error(err, signals);
        } else if self.linux() && delivery.events.len() >= POSSIBLE_OVERFLOW_EVENT_COUNT {
            self.deliver_error(
                WatchError::coverage_gap(format!(
                    "possible inotify overflow ({} events in one delivery), catch-up pending",
                    delivery.events.len()
                )),
                signals,
            );
        }
        let events = delivery.events;
        signals.push(Signal::Events(events.clone()));
        if self.linux() {
            self.cover_new_folders(&events, policy, now, signals);
        }
    }

    /// `coverNewFolders`: walk each created folder so files written before
    /// its watch are seen, and ask for a re-subscribe when it already holds
    /// a subfolder.
    fn cover_new_folders(&mut self, events: &[ParcelEvent], policy: &ProjectFilePolicy, now: Instant, signals: &mut Vec<Signal>) {
        let mut created: Vec<&str> = events.iter().filter(|e| e.kind != ParcelKind::Delete).map(|e| e.path.as_str()).collect();
        created.sort_by_key(|p| p.encode_utf16().count());
        let mut walked: Vec<&str> = Vec::new();
        for folder in created {
            if walked.iter().any(|done| is_path_within(done, folder)) {
                continue;
            }
            if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            walked.push(folder);
            let mut files = Vec::new();
            let mut state = WalkState::default();
            walk(folder, policy, &mut state, &mut |rel| {
                files.push(ParcelEvent { path: join(folder, &rel), kind: ParcelKind::Create });
                true
            });
            if !files.is_empty() {
                signals.push(Signal::Events(files));
            }
            let mut nested = false;
            walk_directories(folder, policy, &mut |d| {
                if d.depth > 0 && d.result == DirStatus::Traverse {
                    nested = true;
                    return false;
                }
                true
            });
            if nested {
                self.request_resubscribe(now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn temp_root(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gmaxd-sub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.ts"), "export const a = 1;\n").unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn resubscribes_only_when_the_ignore_set_changes() {
        let root = temp_root("ignores");
        let (tx, _rx) = channel();
        let mut sub = WatcherSubscription::new(&root, tx);
        let now = Instant::now();
        let mut signals = Vec::new();
        assert_eq!(sub.update(now, &mut signals).unwrap(), UpdateState::Done);
        assert_eq!(sub.subscribes, 1);
        assert_eq!(sub.watched_count(), if cfg!(target_os = "macos") { 1 } else { 2 }, "the root and src; FSEvents walks nothing");
        sub.update(now, &mut signals).unwrap();
        assert_eq!(sub.subscribes, 1, "the same ignore set keeps the subscription");
        std::fs::write(format!("{root}/.gitignore"), "dist\n").unwrap();
        sub.update(now, &mut signals).unwrap();
        assert_eq!(sub.subscribes, 2, "a new rule subscribes again");
        assert!(signals.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_vanished_folder_retries_after_2_4_and_8_seconds_then_fails() {
        let root = temp_root("vanished");
        let (tx, _rx) = channel();
        let mut sub = WatcherSubscription::new(&root, tx);
        let vanished = || WatchError::message(format!("inotify_add_watch on '{root}/src/gone' failed: No such file or directory"));
        sub.fail_next = vec![vanished(), vanished(), vanished(), vanished()];
        let t0 = Instant::now();
        let mut signals = Vec::new();
        assert_eq!(sub.update(t0, &mut signals).unwrap(), UpdateState::Waiting);
        assert!(sub.busy());
        let mut delays = Vec::new();
        let mut now = t0;
        loop {
            for s in signals.drain(..) {
                if let Signal::Retry { delay_ms, vanished: v, .. } = s {
                    assert_eq!(v, format!("{root}/src/gone"));
                    delays.push(delay_ms);
                }
            }
            let Some(at) = sub.next_deadline() else { break };
            assert!(sub.poll_timers(at - Duration::from_millis(1), &mut signals).unwrap().is_none(), "not before its time");
            now = at;
            match sub.poll_timers(now, &mut signals) {
                Ok(Some(UpdateState::Waiting)) => continue,
                Ok(other) => panic!("the 4th failure should fail the update: {other:?}"),
                Err(e) => {
                    assert!(e.message.contains("src/gone"));
                    break;
                }
            }
        }
        assert_eq!(delays, vec![2_000, 4_000, 8_000]);
        assert_eq!(now - t0, Duration::from_millis(14_000));
        assert_eq!(sub.subscribes, 4);

        // A failure that is not a vanished folder fails at once; one that
        // clears on the retry attaches.
        sub.fail_next = vec![WatchError::message("inotify_add_watch on '/x' failed: No space left on device")];
        assert!(sub.update(now, &mut signals).is_err());
        sub.fail_next = vec![vanished()];
        assert_eq!(sub.update(now, &mut signals).unwrap(), UpdateState::Waiting);
        assert_eq!(sub.update(now, &mut signals).unwrap(), UpdateState::Waiting, "a second update queues");
        let at = sub.next_deadline().unwrap();
        assert_eq!(sub.poll_timers(at, &mut signals).unwrap(), Some(UpdateState::Done));
        assert!(!sub.busy() && sub.watched_count() == if cfg!(target_os = "macos") { 1 } else { 2 });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn overflow_and_terminal_errors_are_classified_as_node_does() {
        let root = temp_root("errors");
        let (tx, _rx) = channel();
        let mut sub = WatcherSubscription::new(&root, tx);
        sub.platform = Platform::Linux; // the overflow guess is Linux's
        let now = Instant::now();
        let mut signals = Vec::new();
        sub.update(now, &mut signals).unwrap();
        let policy = ProjectFilePolicy::new(&root);
        let many = |n: usize| -> Vec<ParcelEvent> {
            (0..n).map(|i| ParcelEvent { path: format!("{root}/gone{i}.ts"), kind: ParcelKind::Delete }).collect()
        };
        let generation = sub.generation;
        sub.on_delivery(Delivery { generation, error: None, events: many(4_095) }, &policy, now, &mut signals);
        assert!(matches!(signals.as_slice(), [Signal::Events(e)] if e.len() == 4_095), "4,095 events are not a gap");
        signals.clear();
        sub.on_delivery(Delivery { generation, error: None, events: many(4_096) }, &policy, now, &mut signals);
        assert!(matches!(&signals[..], [Signal::Error(_), Signal::Gap(g), Signal::Events(_)] if g.coverage_gap));
        signals.clear();
        sub.on_delivery(Delivery { generation: generation - 1, error: None, events: many(1) }, &policy, now, &mut signals);
        assert!(signals.is_empty(), "a delivery from an older subscription is dropped");
        sub.on_delivery(
            Delivery { generation, error: Some(WatchError::message("Error reading from inotify")), events: vec![] },
            &policy,
            now,
            &mut signals,
        );
        assert!(matches!(&signals[..], [Signal::Error(_), Signal::Terminal(_), Signal::Events(e)] if e.is_empty()));
        assert!(sub.failed());
        signals.clear();
        sub.update(now, &mut signals).unwrap();
        assert!(!sub.failed(), "the next update subscribes again after a terminal error");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn on_macos_a_big_delivery_is_no_gap_and_a_new_folder_is_not_walked() {
        let root = temp_root("darwin");
        let (tx, _rx) = channel();
        let mut sub = WatcherSubscription::new(&root, tx);
        sub.platform = Platform::Darwin;
        let now = Instant::now();
        let mut signals = Vec::new();
        sub.update(now, &mut signals).unwrap();
        signals.clear();
        let policy = ProjectFilePolicy::new(&root);
        let generation = sub.generation;
        let many: Vec<ParcelEvent> =
            (0..4_096).map(|i| ParcelEvent { path: format!("{root}/gone{i}.ts"), kind: ParcelKind::Delete }).collect();
        sub.on_delivery(Delivery { generation, error: None, events: many }, &policy, now, &mut signals);
        assert!(matches!(signals.as_slice(), [Signal::Events(e)] if e.len() == 4_096), "FSEvents reports its own gaps");
        signals.clear();
        std::fs::create_dir_all(format!("{root}/nest/inner")).unwrap();
        std::fs::write(format!("{root}/nest/inner/c.ts"), "export const c = 3;\n").unwrap();
        let created = ParcelEvent { path: format!("{root}/nest"), kind: ParcelKind::Create };
        sub.on_delivery(Delivery { generation, error: None, events: vec![created.clone()] }, &policy, now, &mut signals);
        assert!(matches!(signals.as_slice(), [Signal::Events(e)] if e == &vec![created]), "the recursive stream sees its files");
        assert_eq!(sub.next_deadline(), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_folder_is_walked_and_one_with_a_subfolder_resubscribes_after_5_minutes() {
        let root = temp_root("newfolder");
        let (tx, _rx) = channel();
        let mut sub = WatcherSubscription::new(&root, tx);
        sub.platform = Platform::Linux; // FSEvents watches new folders on its own
        let t0 = Instant::now();
        let mut signals = Vec::new();
        sub.update(t0, &mut signals).unwrap();
        let policy = ProjectFilePolicy::new(&root);
        std::fs::create_dir_all(format!("{root}/flat")).unwrap();
        std::fs::write(format!("{root}/flat/b.ts"), "export const b = 2;\n").unwrap();
        let generation = sub.generation;
        let created = |p: &str| ParcelEvent { path: format!("{root}/{p}"), kind: ParcelKind::Create };
        sub.on_delivery(Delivery { generation, error: None, events: vec![created("flat")] }, &policy, t0, &mut signals);
        assert!(matches!(&signals[1], Signal::Events(e) if e == &vec![created("flat/b.ts")]));
        assert_eq!(sub.next_deadline(), None, "a folder with no subfolder needs no re-subscribe");
        signals.clear();
        std::fs::create_dir_all(format!("{root}/nest/inner")).unwrap();
        std::fs::write(format!("{root}/nest/inner/c.ts"), "export const c = 3;\n").unwrap();
        sub.on_delivery(Delivery { generation, error: None, events: vec![created("nest")] }, &policy, t0, &mut signals);
        assert!(matches!(&signals[1], Signal::Events(e) if e == &vec![created("nest/inner/c.ts")]));
        assert_eq!(sub.coverage_gap(), Some(NEW_FOLDERS_UNWATCHED));
        let due = t0 + Duration::from_millis(NEW_FOLDER_RESUBSCRIBE_DELAY_MS);
        assert_eq!(sub.next_deadline(), Some(due));
        signals.clear();
        sub.poll_timers(due, &mut signals).unwrap();
        assert!(matches!(signals.as_slice(), [Signal::ResubscribeDue]));
        let before = sub.subscribes;
        sub.update(due, &mut signals).unwrap();
        assert_eq!(sub.subscribes, before + 1, "the due re-subscribe is forced though the ignore set is unchanged");
        assert_eq!(sub.coverage_gap(), None);
        assert_eq!(sub.watched_count(), if cfg!(target_os = "macos") { 1 } else { 5 }, "root, src, flat, nest and nest/inner");
        let _ = std::fs::remove_dir_all(&root);
    }
}
