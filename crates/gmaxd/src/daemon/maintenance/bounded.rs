//! `startBoundedCleanupLoop`: not yet ported (R6-3v step 3).

pub fn loop_started() {}

pub fn tick(_ctx: &crate::daemon::commands::indexing::Ctx) {}

/// `boundedMaintenanceStatus()`.
pub fn status() -> Option<serde_json::Value> {
    None
}

pub fn current() -> Option<crate::daemon::commands::indexing::optimize::Cleanup> {
    None
}
