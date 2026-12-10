//! A minimal stand-in for Node's `OperationCoordinator`, enough for the
//! indexing commands: the names of the operations running
//! (`activeOperationNames`), shared operations that run beside each other
//! and wait while an exclusive one runs (`runSharedOperation`,
//! `runExclusive`), and 1 lock per project root (`withProjectLock`).
//!
//! Differs from Node: no closing or closed state, no queue limit
//! (`OperationBusyError`) and no read windows; an exclusive operation waits
//! for the shared ones already running, and a shared one waits behind an
//! exclusive one that is waiting (tokio's `RwLock` is fair).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

/// `BULK_INDEX_OPERATIONS`.
pub const BULK_INDEX_OPERATIONS: &[&str] = &["add-project", "ensure-project", "index-project", "index-pending"];
/// `MAINTENANCE_DEFERRING_OPERATIONS`: the bulk ones and a full-text build.
pub const MAINTENANCE_DEFERRING_OPERATIONS: &[&str] =
    &["add-project", "ensure-project", "index-project", "index-pending", "fts-build"];

static ACTIVE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static GATE: LazyLock<Arc<RwLock<()>>> = LazyLock::new(|| Arc::new(RwLock::new(())));
static ROOTS: LazyLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = LazyLock::new(Default::default);

enum Gate {
    Shared(#[allow(dead_code)] OwnedRwLockReadGuard<()>),
    Exclusive(#[allow(dead_code)] OwnedRwLockWriteGuard<()>),
}

/// A running operation; its name leaves the active list when it drops.
pub struct Running {
    name: &'static str,
    _gate: Gate,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = active.iter().position(|n| *n == self.name) {
            active.remove(i);
        }
    }
}

fn running(name: &'static str, gate: Gate) -> Running {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).push(name);
    Running { name, _gate: gate }
}

/// `runSharedOperation(name)`: runs beside other shared operations.
pub async fn shared(name: &'static str) -> Running {
    running(name, Gate::Shared(GATE.clone().read_owned().await))
}

/// `runExclusive(name)`: runs alone.
pub async fn exclusive(name: &'static str) -> Running {
    running(name, Gate::Exclusive(GATE.clone().write_owned().await))
}

/// `activeOperationNames()`.
pub fn active_names() -> Vec<&'static str> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether any of `names` is running.
pub fn any_active(names: &[&str]) -> bool {
    active_names().iter().any(|n| names.contains(n))
}

/// `withProjectLock(root)`: 1 operation per project root at a time.
pub async fn project_lock(root: &str) -> OwnedMutexGuard<()> {
    let lock = ROOTS.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_string()).or_default().clone();
    lock.lock_owned().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn names_leave_when_the_operation_ends() {
        let a = shared("index-project").await;
        let b = shared("index-project").await;
        assert!(any_active(BULK_INDEX_OPERATIONS));
        drop(a);
        assert!(any_active(&["index-project"]));
        drop(b);
        assert!(!any_active(&["index-project"]));
    }

    #[tokio::test]
    async fn an_exclusive_operation_waits_for_the_shared_ones() {
        let s = shared("fts-build").await;
        let waiting = tokio::spawn(async { exclusive("repair").await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop(s);
        let held = waiting.await.unwrap();
        assert!(any_active(&["repair"]));
        drop(held);
    }
}
