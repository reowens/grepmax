//! The store the daemon serves, shared by every request and replaced after
//! each committed write.

use crate::cli::admin::budget::Held;
use crate::store::Store;
use anyhow::Result;
use std::sync::{Arc, Mutex, RwLock};

/// The served store, reopened after each committed write by whichever
/// watcher made it. Reopens are serialized, and a reopen keeps the store it
/// finds when that is already at the same or a higher version, so 2
/// watchers finishing out of order never step it back.
pub struct StoreSlot {
    dir: String,
    current: RwLock<Option<Arc<Store>>>,
    reopen: Mutex<()>,
    reservation: Mutex<Option<Held>>,
}

/// Whether a store reopened at `next` replaces the one at `current`.
pub fn newer_version(current: u64, next: u64) -> bool {
    next > current
}

impl StoreSlot {
    pub fn new(dir: &str) -> Self {
        StoreSlot { dir: dir.to_string(), current: RwLock::new(None), reopen: Mutex::new(()), reservation: Mutex::new(None) }
    }

    /// The store's folder.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// `resourceBudget.reserve(cacheMb, "native-store")`, which Node's
    /// `VectorDB` takes before an ordinary connection opens: 1 reservation
    /// for the slot's life, so a swap that opens the new store before it
    /// drops the old one charges nothing twice. A refusal pauses heavy work
    /// and the store still opens, the service staying available.
    pub fn reserve_native(&self) {
        let mut held = self.reservation.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_some() {
            return;
        }
        match crate::cli::admin::budget::hold(crate::store::cache_mb() as f64, "native-store") {
            Ok(h) => *held = Some(h),
            Err(e) => crate::daemon::pressure::Host::pause(&crate::daemon::pressure::Live, &e.to_string()),
        }
    }

    pub fn get(&self) -> Option<Arc<Store>> {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Opens the store for the first time; a commit's reopen waits for it.
    #[allow(clippy::await_holding_lock)]
    pub async fn open(&self) -> Result<Arc<Store>> {
        let _serial = self.reopen.lock().unwrap_or_else(|e| e.into_inner());
        let store = Arc::new(Store::open(&self.dir).await?);
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(store.clone());
        Ok(store)
    }

    /// Opens the store afresh and serves it whatever version it is at: after
    /// a rebuild drops and recreates the table its versions start again, so
    /// a commit's reopen would keep the dropped table's handle. A new
    /// session too, so nothing cached from the dropped table is read. On a
    /// blocking thread, as [`Self::after_commit`].
    pub fn replace(&self, handle: &tokio::runtime::Handle) -> Result<()> {
        let _serial = self.reopen.lock().unwrap_or_else(|e| e.into_inner());
        let store = Arc::new(handle.block_on(Store::open(&self.dir))?);
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
        Ok(())
    }

    /// After a commit, on the watcher's thread.
    pub fn after_commit(&self, handle: &tokio::runtime::Handle) {
        let _serial = self.reopen.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = self.get() else { return };
        match handle.block_on(current.reopen(&self.dir)) {
            Ok(next) => {
                let mut slot = self.current.write().unwrap_or_else(|e| e.into_inner());
                let held = slot.as_ref().map_or(0, |s| s.version);
                if newer_version(held, next.version) {
                    *slot = Some(Arc::new(next));
                }
            }
            Err(e) => eprintln!("[gmaxd] store reopen after a commit failed: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_replaces_the_store() {
        assert!(newer_version(7, 8));
        assert!(!newer_version(8, 8));
        assert!(!newer_version(9, 8));
    }

    #[test]
    fn a_commit_before_the_first_open_changes_nothing() {
        let slot = StoreSlot::new("/nowhere");
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        slot.after_commit(rt.handle());
        assert!(slot.get().is_none());
    }
}
