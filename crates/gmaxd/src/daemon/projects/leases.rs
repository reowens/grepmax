//! `src/lib/daemon/watch-leases.ts`: who wants which project watched, and
//! until when. A project is watched only while a live lease holds it: an MCP
//! server's `mcp:<pid>` lease ends with its process, session and CLI leases
//! expire after their TTL, and a pinned lease never expires. Leases persist
//! to `watch-leases.json` so a restart keeps them.
//!
//! Times and pids are JavaScript numbers (`f64`); `Math.max` and `Math.min`
//! keep a NaN, as Node's do.

use crate::generation::js_number;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::PathBuf;

pub const PIN_HOLDER: &str = "pin";
pub const DEFAULT_LEASE_TTL_MS: f64 = 30.0 * 60.0 * 1000.0;
/// Upper bound on a requested TTL.
pub const MAX_LEASE_TTL_MS: f64 = 12.0 * 60.0 * 60.0 * 1000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct WatchLease {
    pub root: String,
    pub holder: String,
    /// The lease also ends when this process exits.
    pub pid: Option<f64>,
    pub expires_at: f64,
    /// Never expires; `expires_at` is only reported.
    pub pinned: bool,
}

impl WatchLease {
    /// The object Node holds, in its key order; an absent pid is left out.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("root".into(), json!(self.root));
        m.insert("holder".into(), json!(self.holder));
        if let Some(pid) = self.pid {
            m.insert("pid".into(), js_number(pid));
        }
        m.insert("expiresAt".into(), js_number(self.expires_at));
        if self.pinned {
            m.insert("pinned".into(), json!(true));
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LeaseRequest {
    pub holder: String,
    pub pid: Option<f64>,
    pub ttl_ms: f64,
    pub pinned: bool,
}

/// `defaultIsPidAlive`: `process.kill(pid, 0)` succeeds or fails with EPERM.
/// A pid that is not an integer makes `process.kill` throw, which is dead.
pub fn default_is_pid_alive(pid: f64) -> bool {
    if pid.fract() != 0.0 || pid < i32::MIN as f64 || pid > i32::MAX as f64 {
        return false;
    }
    if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

pub type Clock = Box<dyn Fn() -> f64 + Send + Sync>;
pub type PidCheck = Box<dyn Fn(f64) -> bool + Send + Sync>;

pub struct WatchLeases {
    /// Keyed `root\0holder`, in Node's `Map` order.
    leases: IndexMap<String, WatchLease>,
    file: Option<PathBuf>,
    now: Clock,
    is_pid_alive: PidCheck,
}

impl WatchLeases {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self::with(file, Box::new(|| crate::walk::watch::recovery::now_ms() as f64), Box::new(default_is_pid_alive))
    }

    pub fn with(file: Option<PathBuf>, now: Clock, is_pid_alive: PidCheck) -> Self {
        WatchLeases { leases: IndexMap::new(), file, now, is_pid_alive }
    }

    fn key(root: &str, holder: &str) -> String {
        format!("{root}\0{holder}")
    }

    /// Take or renew a lease. True when the root was not wanted before.
    pub fn acquire(&mut self, root: &str, req: &LeaseRequest) -> bool {
        let was_wanted = self.is_wanted(root);
        let ttl = js_min(js_max(req.ttl_ms, 1000.0), MAX_LEASE_TTL_MS);
        let now = (self.now)();
        let lease = if req.pinned {
            WatchLease { root: root.into(), holder: req.holder.clone(), pid: None, expires_at: now, pinned: true }
        } else {
            WatchLease { root: root.into(), holder: req.holder.clone(), pid: req.pid, expires_at: now + ttl, pinned: false }
        };
        self.leases.insert(Self::key(root, &req.holder), lease);
        self.persist();
        !was_wanted
    }

    /// Drop one holder's lease, or every lease on the root when `holder` is
    /// `None`.
    pub fn release(&mut self, root: &str, holder: Option<&str>) {
        let before = self.leases.len();
        self.leases.retain(|_, l| !(l.root == root && holder.is_none_or(|h| l.holder == h)));
        if self.leases.len() != before {
            self.persist();
        }
    }

    fn is_live(&self, lease: &WatchLease) -> bool {
        if lease.pinned {
            return true;
        }
        // `expiresAt <= now` is false for NaN, so a NaN lease stays live.
        if lease.expires_at <= (self.now)() {
            return false;
        }
        lease.pid.is_none_or(|pid| (self.is_pid_alive)(pid))
    }

    pub fn is_wanted(&self, root: &str) -> bool {
        self.leases.values().any(|l| l.root == root && self.is_live(l))
    }

    /// Drop dead leases. Returns the roots that were wanted before and are
    /// not now, in the order their first lease was stored.
    pub fn sweep(&mut self) -> Vec<String> {
        let mut before: Vec<String> = Vec::new();
        for l in self.leases.values() {
            if !before.contains(&l.root) {
                before.push(l.root.clone());
            }
        }
        let dead: Vec<String> = self.leases.iter().filter(|(_, l)| !self.is_live(l)).map(|(k, _)| k.clone()).collect();
        if dead.is_empty() {
            return Vec::new();
        }
        for k in &dead {
            self.leases.shift_remove(k);
        }
        self.persist();
        let after = self.wanted_roots();
        before.into_iter().filter(|r| !after.contains(r)).collect()
    }

    pub fn wanted_roots(&self) -> HashSet<String> {
        self.leases.values().filter(|l| self.is_live(l)).map(|l| l.root.clone()).collect()
    }

    /// Live leases, for `gmax status`; a pinned one reports now plus the TTL
    /// ceiling.
    pub fn list(&self) -> Vec<WatchLease> {
        let now = (self.now)();
        self.leases
            .values()
            .filter(|l| self.is_live(l))
            .map(|l| {
                let mut l = l.clone();
                if l.pinned {
                    l.expires_at = now + MAX_LEASE_TTL_MS;
                }
                l
            })
            .collect()
    }

    /// Reads the persisted leases, keeping the live ones. A missing or
    /// corrupt file, or an entry of the wrong shape, is skipped.
    pub fn load(&mut self) {
        let Some(file) = &self.file else { return };
        let Ok(text) = std::fs::read(file) else { return };
        let Ok(Value::Array(raw)) = serde_json::from_slice::<Value>(&text) else { return };
        for entry in raw {
            let (Some(root), Some(holder), Some(expires_at)) = (
                entry.get("root").and_then(Value::as_str),
                entry.get("holder").and_then(Value::as_str),
                entry.get("expiresAt").and_then(Value::as_f64),
            ) else {
                continue;
            };
            let lease = if entry.get("pinned") == Some(&Value::Bool(true)) {
                WatchLease { root: root.into(), holder: holder.into(), pid: None, expires_at, pinned: true }
            } else {
                WatchLease {
                    root: root.into(),
                    holder: holder.into(),
                    pid: entry.get("pid").and_then(Value::as_f64),
                    expires_at: js_min(expires_at, (self.now)() + MAX_LEASE_TTL_MS),
                    pinned: false,
                }
            };
            if self.is_live(&lease) {
                self.leases.insert(Self::key(&lease.root, &lease.holder), lease);
            }
        }
    }

    /// `JSON.stringify` of the leases to `<file>.<pid>.tmp`, renamed over the
    /// file. A failure is ignored: the next renewal restores the lease.
    fn persist(&self) {
        let Some(file) = &self.file else { return };
        let _ = (|| -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut tmp = file.clone().into_os_string();
            tmp.push(format!(".{}.tmp", std::process::id()));
            let all = Value::Array(self.leases.values().map(WatchLease::to_json).collect());
            std::fs::write(&tmp, all.to_string())?;
            std::fs::rename(&tmp, file)
        })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct World {
        now: Arc<Mutex<f64>>,
        alive: Arc<Mutex<HashSet<i64>>>,
    }

    impl World {
        fn new() -> Self {
            World { now: Arc::new(Mutex::new(1_000_000.0)), alive: Arc::new(Mutex::new([100, 200].into())) }
        }
        fn make(&self, file: Option<PathBuf>) -> WatchLeases {
            let (now, alive) = (self.now.clone(), self.alive.clone());
            WatchLeases::with(file, Box::new(move || *now.lock().unwrap()), Box::new(move |p| alive.lock().unwrap().contains(&(p as i64))))
        }
        fn advance(&self, ms: f64) {
            *self.now.lock().unwrap() += ms;
        }
    }

    fn req(holder: &str, pid: Option<f64>, ttl_ms: f64) -> LeaseRequest {
        LeaseRequest { holder: holder.into(), pid, ttl_ms, pinned: false }
    }

    #[test]
    fn newly_wanted_only_on_the_first_lease() {
        let w = World::new();
        let mut l = w.make(None);
        assert!(l.acquire("/a", &req("mcp:100", Some(100.0), 60_000.0)));
        assert!(!l.acquire("/a", &req("mcp:200", Some(200.0), 60_000.0)));
        assert!(!l.acquire("/a", &req("mcp:100", Some(100.0), 60_000.0)));
        assert_eq!(l.wanted_roots(), HashSet::from(["/a".to_string()]));
    }

    #[test]
    fn a_root_stays_while_any_holder_lives() {
        let w = World::new();
        let mut l = w.make(None);
        l.acquire("/a", &req("mcp:100", Some(100.0), 60_000.0));
        l.acquire("/a", &req("mcp:200", Some(200.0), 60_000.0));
        w.alive.lock().unwrap().remove(&100);
        assert_eq!(l.sweep(), Vec::<String>::new());
        assert!(l.is_wanted("/a"));
        w.alive.lock().unwrap().remove(&200);
        assert!(!l.is_wanted("/a"));
        assert_eq!(l.sweep(), vec!["/a".to_string()]);
        assert_eq!(l.sweep(), Vec::<String>::new());
    }

    #[test]
    fn ttl_expiry_renewal_cap_and_release() {
        let w = World::new();
        let mut l = w.make(None);
        l.acquire("/a", &req("cli", None, 60_000.0));
        w.advance(50_000.0);
        l.acquire("/a", &req("cli", None, 60_000.0));
        w.advance(50_000.0);
        assert!(l.is_wanted("/a"));
        w.advance(20_000.0);
        assert_eq!(l.sweep(), vec!["/a".to_string()]);

        l.acquire("/c", &req("cli", None, MAX_LEASE_TTL_MS * 10.0));
        w.advance(MAX_LEASE_TTL_MS + 1.0);
        assert!(!l.is_wanted("/c"));

        l.acquire("/a", &req("session:x", None, 60_000.0));
        l.acquire("/a", &req("mcp:100", Some(100.0), 60_000.0));
        l.acquire("/b", &req("session:x", None, 60_000.0));
        l.release("/a", Some("session:x"));
        assert!(l.is_wanted("/a") && l.is_wanted("/b"));
        l.release("/a", None);
        assert!(!l.is_wanted("/a") && l.is_wanted("/b"));
    }

    #[test]
    fn pinned_leases_never_expire_and_report_the_ceiling() {
        let w = World::new();
        let mut l = w.make(None);
        l.acquire("/p", &LeaseRequest { holder: PIN_HOLDER.into(), pid: Some(999.0), ttl_ms: 1.0, pinned: true });
        w.advance(MAX_LEASE_TTL_MS * 3.0);
        assert!(l.is_wanted("/p"));
        let listed = l.list();
        assert_eq!(listed[0].expires_at, 1_000_000.0 + MAX_LEASE_TTL_MS * 4.0);
        assert_eq!(listed[0].to_json(), json!({"root": "/p", "holder": "pin", "expiresAt": 173_800_000, "pinned": true}));
    }

    #[test]
    fn persistence_restores_live_leases_in_nodes_shape() {
        let dir = std::env::temp_dir().join(format!("gmaxd-leases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("watch-leases.json");
        let w = World::new();
        let mut first = w.make(Some(file.clone()));
        first.acquire("/live", &req("mcp:100", Some(100.0), 60_000.0));
        first.acquire("/dead", &req("mcp:300", Some(300.0), 60_000.0));
        first.acquire("/short", &req("cli", None, 1_000.0));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"[{"root":"/live","holder":"mcp:100","pid":100,"expiresAt":1060000},{"root":"/dead","holder":"mcp:300","pid":300,"expiresAt":1060000},{"root":"/short","holder":"cli","expiresAt":1001000}]"#
        );
        w.advance(5_000.0);
        let mut second = w.make(Some(file.clone()));
        second.load();
        assert_eq!(second.wanted_roots(), HashSet::from(["/live".to_string()]));

        std::fs::write(&file, "{not json").unwrap();
        let mut corrupt = w.make(Some(file));
        corrupt.load();
        assert!(corrupt.wanted_roots().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
