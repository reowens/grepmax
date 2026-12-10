//! proper-lockfile 4.1.2's `updateLock` for the daemon's lock directory:
//! each update stats the lock and checks its mtime is still the one this
//! daemon set, then sets a new one. A lock that is gone or whose mtime
//! someone else changed is compromised, and so is a failed stat or `utimes`
//! once the last good update is more than `stale` ms old; any other failure
//! is tried again 1 s later.

use crate::lease::lock::set_times;
use crate::lease::now_ms;
use std::io;
use std::path::PathBuf;

/// The delay after a failed stat or `utimes` that is not yet compromised.
pub const RETRY_MS: u64 = 1_000;

pub struct Keeper {
    dir: PathBuf,
    stale: i64,
    /// `lock.mtime`, in whole ms.
    mtime: i64,
    /// `mtimePrecision === "s"`.
    seconds: bool,
    /// `lock.lastUpdate`.
    last_update: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Updated,
    Retry,
    /// `ECOMPROMISED`, with its message.
    Compromised(String),
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000
}

impl Keeper {
    /// The lock just taken: its probed mtime and the precision it shows.
    pub fn new(dir: PathBuf, stale: i64) -> io::Result<Keeper> {
        let mtime = mtime_ms(&std::fs::metadata(&dir)?);
        Ok(Keeper { dir, stale, mtime, seconds: mtime % 1000 == 0, last_update: now_ms() })
    }

    fn failed(&self, e: io::Error) -> Step {
        let over = self.last_update + self.stale < now_ms();
        if e.kind() == io::ErrorKind::NotFound || over { Step::Compromised(e.to_string()) } else { Step::Retry }
    }

    pub fn update(&mut self) -> Step {
        let meta = match std::fs::metadata(&self.dir) {
            Ok(m) => m,
            Err(e) => return self.failed(e),
        };
        if mtime_ms(&meta) != self.mtime {
            return Step::Compromised("Unable to update lock within the stale threshold".into());
        }
        // `getMtime(precision)`.
        let now = now_ms();
        let mtime = if self.seconds { (now as f64 / 1000.0).ceil() as i64 * 1000 } else { now };
        if let Err(e) = set_times(&self.dir, mtime) {
            return self.failed(e);
        }
        self.mtime = mtime;
        self.last_update = now_ms();
        Step::Updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease::lock::acquire;

    fn lock(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmaxd-keeper-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let l = dir.join("daemon.lock.lock");
        assert!(acquire(&l, 120_000).unwrap());
        l
    }

    #[test]
    fn updates_keep_the_lock_fresh_with_the_mtime_they_set() {
        let l = lock("fresh");
        let mut k = Keeper::new(l.clone(), 120_000).unwrap();
        assert!(!k.seconds, "the probe's mtime ends in 5 ms");
        assert_eq!(k.update(), Step::Updated);
        assert_eq!(k.update(), Step::Updated);
        assert_eq!(mtime_ms(&std::fs::metadata(&l).unwrap()), k.mtime);
        std::fs::remove_dir_all(l.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_removed_lock_is_compromised() {
        let l = lock("removed");
        let mut k = Keeper::new(l.clone(), 120_000).unwrap();
        std::fs::remove_dir(&l).unwrap();
        assert!(matches!(k.update(), Step::Compromised(_)));
        std::fs::remove_dir_all(l.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_lock_another_daemon_took_is_compromised() {
        let l = lock("taken");
        let mut k = Keeper::new(l.clone(), 120_000).unwrap();
        // Removed and taken again by another daemon, which probes its own mtime.
        std::fs::remove_dir(&l).unwrap();
        assert!(acquire(&l, 120_000).unwrap());
        set_times(&l, k.mtime + 1000).unwrap();
        assert_eq!(k.update(), Step::Compromised("Unable to update lock within the stale threshold".into()));
        std::fs::remove_dir_all(l.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_failure_other_than_enoent_retries_until_the_lock_is_stale() {
        let dir = std::env::temp_dir().join(format!("gmaxd-keeper-{}-retry", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lock")).unwrap();
        let mut k = Keeper::new(dir.join("lock"), 120_000).unwrap();
        // ENOTDIR: the path now runs through a file.
        std::fs::write(dir.join("plain"), "").unwrap();
        k.dir = dir.join("plain").join("x");
        assert_eq!(k.update(), Step::Retry);
        k.last_update -= 120_001;
        assert!(matches!(k.update(), Step::Compromised(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
