//! A watched project's write hold: `WatcherManager.pauseAll` and
//! `resumePaused` for 1 processor, shared between the daemon, which asks
//! for the hold and waits for it, and the project's watcher thread, which
//! keeps its subscription and keeps queuing events while it holds.
//!
//! The daemon calls [`WriteHold::request`] (`processor.pause(graceMs)`): the
//! queue's batch control is paused at once, so a running batch is cancelled
//! (grace 0) or given its grace, and the watcher thread, between steps,
//! starts no batch or catch-up and releases its shared store lease, then
//! reports held. [`WriteHold::wait_held`] returns once it has, or once the
//! thread has ended or been told to stop. [`WriteHold::release`]
//! (`processor.resume()`) lets the thread take its lease again and resume.
//!
//! Differs from Node: each processor holds its own shared store lease, so a
//! held processor releases it for the exclusive one the version cleanup
//! takes and takes it again on resume; Node's 1 `VectorDB` upgrades and
//! downgrades its single lease.

use super::control::BatchControl;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct State {
    /// The grace the daemon asked for, while it holds writes.
    requested: Option<u64>,
    /// The watcher has stopped starting work and released its lease.
    held: bool,
    /// The watcher thread has ended.
    gone: bool,
    /// The running queue's batch control, once the watcher has one.
    control: Option<Arc<BatchControl>>,
    /// Wakes the watcher if it is waiting for a native delivery.
    wake_on_stop: Option<Box<dyn FnOnce() + Send>>,
    /// The daemon is stopping the watcher.
    closed: bool,
}

#[derive(Default)]
pub struct WriteHold {
    state: Mutex<State>,
    changed: Condvar,
}

impl WriteHold {
    /// A hold, already asked for with `grace_ms` when `Some`, as a processor
    /// made while the manager is paused starts paused.
    pub fn new(requested: Option<u64>) -> Arc<Self> {
        let hold = WriteHold::default();
        hold.lock().requested = requested;
        Arc::new(hold)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `processor.pause(graceMs)`: from now on no batch starts, and a running
    /// one is cancelled now (grace 0) or once its grace has passed.
    pub fn request(&self, grace_ms: u64) {
        let mut s = self.lock();
        s.requested = Some(grace_ms);
        if let Some(control) = &s.control {
            control.pause(grace_ms);
        }
    }

    /// Cancel the running batch, prevent another, and wake the watcher to
    /// observe its stop flag.
    pub fn close(&self, stop: &AtomicBool) {
        let mut s = self.lock();
        s.closed = true;
        if let Some(control) = &s.control {
            control.close();
        }
        stop.store(true, Ordering::SeqCst);
        let wake = s.wake_on_stop.take();
        drop(s);
        self.changed.notify_all();
        if let Some(wake) = wake {
            wake();
        }
    }

    /// `processor.resume()`.
    pub fn release(&self) {
        self.lock().requested = None;
        self.changed.notify_all();
    }

    /// The watcher holds.
    pub fn held(&self) -> bool {
        self.lock().held
    }

    /// The grace asked for, while the daemon holds writes.
    pub fn requested(&self) -> Option<u64> {
        self.lock().requested
    }

    /// Blocks until the watcher holds, its thread has ended, `stop` is set or
    /// the hold was released.
    pub fn wait_held(&self, stop: &AtomicBool) {
        let mut s = self.lock();
        while s.requested.is_some() && !s.held && !s.gone && !stop.load(Ordering::SeqCst) {
            s = self.changed.wait_timeout(s, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// The watcher thread's queue control; a hold already asked for pauses it.
    pub fn attach(&self, control: Arc<BatchControl>, wake_on_stop: impl FnOnce() + Send + 'static) {
        let mut s = self.lock();
        if let Some(grace) = s.requested {
            control.pause(grace);
        }
        if s.closed {
            control.close();
        } else {
            s.wake_on_stop = Some(Box::new(wake_on_stop));
        }
        s.control = Some(control);
    }

    /// The watcher thread holds (`true`) or has resumed (`false`).
    pub fn set_held(&self, held: bool) {
        self.lock().held = held;
        self.changed.notify_all();
    }

    /// The watcher thread has ended.
    pub fn ended(&self) {
        let mut s = self.lock();
        s.gone = true;
        s.control = None;
        s.wake_on_stop = None;
        drop(s);
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::watch::control::{AbortReason, system_clock};

    #[test]
    fn a_request_pauses_the_control_and_cancels_its_batch() {
        let hold = WriteHold::new(None);
        let control = BatchControl::new(system_clock());
        hold.attach(control.clone(), || {});
        control.begin_batch(60_000);
        hold.request(0);
        assert_eq!(control.aborted(), Some(AbortReason::Cancelled));
        assert!(control.pause_reason().is_some());
        assert_eq!(hold.requested(), Some(0));
        hold.release();
        assert_eq!(hold.requested(), None);
    }

    #[test]
    fn shutdown_closes_the_batch_and_wakes_a_waiting_watcher() {
        let hold = WriteHold::new(None);
        let control = BatchControl::new(system_clock());
        let (wake, waiting) = std::sync::mpsc::channel();
        let stop = AtomicBool::new(false);
        hold.attach(control.clone(), move || wake.send(()).unwrap());
        control.begin_batch(60_000);
        hold.close(&stop);
        assert_eq!(waiting.try_recv(), Ok(()));
        assert!(stop.load(Ordering::SeqCst));
        assert_eq!(control.aborted(), Some(AbortReason::Cancelled));

        let early = WriteHold::new(None);
        let stop = AtomicBool::new(false);
        early.close(&stop);
        let control = BatchControl::new(system_clock());
        early.attach(control.clone(), || panic!("a closed watcher does not wait for events"));
        assert!(stop.load(Ordering::SeqCst));
        assert!(control.is_closed());
    }

    #[test]
    fn a_hold_asked_for_before_the_queue_exists_pauses_it_on_attach() {
        let hold = WriteHold::new(Some(0));
        let control = BatchControl::new(system_clock());
        hold.attach(control.clone(), || {});
        assert!(control.pause_reason().is_some());
    }

    #[test]
    fn the_wait_ends_when_held_gone_or_stopped() {
        let stop = AtomicBool::new(false);
        let hold = WriteHold::new(Some(0));
        let h = hold.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            h.set_held(true);
        });
        hold.wait_held(&stop);
        t.join().unwrap();
        let gone = WriteHold::new(Some(0));
        gone.ended();
        gone.wait_held(&stop);
        let stopped = WriteHold::new(Some(0));
        stop.store(true, Ordering::SeqCst);
        stopped.wait_held(&stop);
    }
}
