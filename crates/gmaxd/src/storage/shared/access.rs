//! The supervisor and its isolated worker recheck the same generation.
//! The supervisor must reap the worker before mutating the journal at close.
//! Never hand a directory or scratch fd to an ordinary client.
use super::layout::{Phase, Record, Store, nonce};
use super::super::kernel::{self, Key, Policy};
use anyhow::{Context, Result, ensure};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;

pub(super) struct Access<'a> {
    store: &'a Store,
    expected: &'a Record,
    connected: &'a dyn Fn() -> bool,
}

impl<'a> Access<'a> {
    pub(super) fn new(store: &'a Store, expected: &'a Record, connected: &'a dyn Fn() -> bool) -> Self {
        Self { store, expected, connected }
    }

    // Check revocation before work, before writes and again before
    // publishing a result. An earlier successful unlock is insufficient.
    fn check(&self) -> Result<Policy> {
        let r = self.expected;
        let generation = r.generation.as_deref().context("Missing unlock generation.")?;
        ensure!(matches!(r.phase, Phase::Provisioning | Phase::Opening | Phase::Active));
        ensure!((self.connected)() && !self.store.requested(generation)?, "Session cancelled.");
        ensure!(&self.store.load()? == r, "Storage generation changed.");
        let policy = super::recorded_policy(self.store, r)?;
        ensure!(kernel::supported(&policy) && kernel::key(&self.store.wrapper, &policy)? == Key::Owned,
            "Expected an exclusively owned v2 key and supported encryption modes.");
        ensure!((self.connected)() && !self.store.requested(generation)?, "Session cancelled.");
        Ok(policy)
    }

    pub(super) fn verify(&self) -> Result<()> {
        let policy = self.check()?;
        let home = self.store.home()?;
        ensure!(kernel::policy(&home)? == Some(policy));
        let initialize = self.expected.phase == Phase::Provisioning && !self.expected.initialized;
        self.store.check_identity(&home, initialize)?;
        if self.expected.phase == Phase::Opening {
            self.probe_scratch(&home, &policy).context("Encrypted scratch verification failed.")?;
        }
        drop(home);
        self.check()?;
        Ok(())
    }

    fn probe_scratch(&self, home: &File, policy: &Policy) -> Result<()> {
        self.check()?;
        let mut scratch = anonymous(home)?;
        let meta = scratch.metadata()?;
        ensure!(meta.is_file() && meta.nlink() == 0 && meta.mode() & 0o7777 == 0o600);
        ensure!(meta.uid() == home.metadata()?.uid() && meta.dev() == home.metadata()?.dev());
        ensure!(kernel::policy(&scratch)?.as_ref() == Some(policy));
        let challenge = nonce();
        self.check()?;
        scratch.write_all(challenge.as_bytes())?;
        self.check()?;
        scratch.rewind()?;
        let mut readback = [0u8; 32];
        scratch.read_exact(&mut readback)?;
        ensure!(readback.as_slice() == challenge.as_bytes());
        Ok(())
    }
}

// The kernel creates the unnamed file directly under the pinned directory.
// O_EXCL with O_TMPFILE prevents linking it into the name space later.
fn anonymous(home: &File) -> io::Result<File> {
    let flags = libc::O_TMPFILE | libc::O_EXCL | libc::O_RDWR | libc::O_CLOEXEC;
    // SAFETY: live directory fd, terminated relative name and explicit mode.
    let fd = unsafe { libc::openat(home.as_raw_fd(), c".".as_ptr(), flags, 0o600u32) };
    if fd < 0 { return Err(io::Error::last_os_error()) }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires O_TMPFILE support in the scratch directory"]
    fn anonymous_scratch_never_publishes_a_name() {
        let path = std::env::temp_dir().join(nonce());
        std::fs::create_dir(&path).unwrap();
        let home = File::open(&path).unwrap();
        let mut scratch = anonymous(&home).unwrap();
        scratch.write_all(b"synthetic").unwrap();
        assert_eq!(scratch.metadata().unwrap().nlink(), 0);
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        drop(scratch);
        std::fs::remove_dir(path).unwrap();
    }
}
