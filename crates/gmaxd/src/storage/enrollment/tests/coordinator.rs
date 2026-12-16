//! Linux test harness only. One supervisor owns a fresh source and two homes.
//! A restart reopens the fixture without retaining any descriptors or
//! recreating missing state. No production enrollment API.
use super::Fixture;
use super::super::{Source, inspect, metadata, valid_path, writer_markers};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

#[path = "coordinator/cases.rs"]
mod cases;
#[path = "coordinator/processes.rs"]
mod processes;

type Id = [u8; 16];

fn nonce() -> Id {
    *uuid::Uuid::new_v4().as_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Open,
    Closing,
    Draining,
    Checking,
    Excluded,
    Protected,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    // Device and inode pairs suffice for these disposable, local fixtures.
    // They are not a persistent source identity scheme for real mounts.
    binding: Vec<(u64, u64)>,
    phase: Phase,
    // This fixture handles one enrollment. The new operation ID doubles as
    // the generation so work from another fixture cannot be replayed either.
    generation: Id,
    // Only explicit completion removes a participant. Process death releases
    // the kernel lock but cannot acknowledge an uncertain database mutation.
    active: BTreeSet<Id>,
}

impl Journal {
    fn open(&self) -> bool {
        matches!(self.phase, Phase::Open | Phase::Protected)
    }
}

struct Pin {
    path: PathBuf,
    file: File,
}

impl Pin {
    fn directory(path: &Path) -> Result<Self> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)?;
        Ok(Self { path: path.to_owned(), file })
    }

    fn check(&self) -> Result<()> {
        let original = self.file.metadata()?;
        let current = fs::symlink_metadata(&self.path)?;
        ensure!((current.dev(), current.ino()) == (original.dev(), original.ino()));
        ensure!(self.path.canonicalize()? == self.path);
        Ok(())
    }

    fn entry(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.file.as_raw_fd())).join(name)
    }

    fn create(&self, name: &str) -> Result<File> {
        Ok(OpenOptions::new().create_new(true).write(true).mode(0o600).open(self.entry(name))?)
    }

    fn lock_file(&self, name: &str, create: bool) -> Result<Self> {
        let file = if create {
            let file = self.create(name)?;
            file.sync_all()?;
            file
        } else {
            OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(self.entry(name))?
        };
        ensure!(file.metadata()?.is_file());
        Ok(Self { path: self.path.join(name), file })
    }

    // Use a separate open file description for each contender. A cloned fd
    // would share its lock with the supervisor and survive owner interruption.
    fn contender(&self) -> Result<File> {
        let f = OpenOptions::new().read(true).write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&self.path)?;
        let a = self.file.metadata()?;
        let b = f.metadata()?;
        ensure!(b.is_file() && b.nlink() == 1 && (a.dev(), a.ino()) == (b.dev(), b.ino()));
        Ok(f)
    }

    fn exclusive(&self) -> Result<File> {
        let f = self.contender()?;
        f.try_lock()?;
        Ok(f)
    }

    // Never truncate a marker, read its contents or follow a replacement.
    fn reserve(&self, name: &str) -> Result<()> {
        self.check()?;
        if metadata(&self.entry(name))?.is_none() {
            self.create(name)?.sync_all()?;
        }
        let marker = fs::symlink_metadata(self.entry(name))?;
        ensure!(marker.is_file() && marker.nlink() == 1);
        self.file.sync_all()?;
        self.check()
    }
}

struct Rig {
    cleanup: Option<Fixture>,
    base: PathBuf,
    control: Pin,
    source: Pin,
    reservations: Pin,
    homes: [Pin; 2],
    owner: Pin,
    admission: Pin,
    activity: Pin,
    stores: [Pin; 2],
    digest: String,
}

impl Rig {
    fn new() -> Result<Self> {
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.base, fs::Permissions::from_mode(0o700))?;
        let mut rig = Self::attach(&fixture.base, true)?;
        rig.cleanup = Some(fixture);
        rig.save(&Journal {
            binding: rig.binding()?, phase: Phase::Open, generation: nonce(), active: BTreeSet::new(),
        })?;
        File::open(&rig.base)?.sync_all()?;
        Ok(rig)
    }

    fn restart(mut self) -> Result<Self> {
        let fixture = self.cleanup.take().context("fixture is owned by the supervisor")?;
        drop(self);
        let mut rig = Self::attach(&fixture.base, false)?;
        rig.cleanup = Some(fixture);
        let _mutex = rig.admission.exclusive()?;
        rig.load()?;
        Ok(rig)
    }

    fn attach(base: &Path, create: bool) -> Result<Self> {
        let control = base.join("control");
        let projects = base.join("projects");
        let source = projects.join("synthetic");
        let primary = base.join("primary");
        let secondary = base.join("secondary");
        let reservations = primary.join("private-roots");
        if create {
            for dir in [&control, &secondary, &reservations] {
                fs::DirBuilder::new().mode(0o700).create(dir)?;
            }
            File::open(&primary)?.sync_all()?;
            File::open(&projects)?.sync_all()?;
        }
        let control = Pin::directory(&control)?;
        Ok(Self {
            owner: control.lock_file("owner", create)?,
            admission: control.lock_file("admission", create)?,
            activity: control.lock_file("activity", create)?,
            stores: [control.lock_file("first", create)?, control.lock_file("second", create)?],
            control,
            homes: [Pin::directory(&primary)?, Pin::directory(&secondary)?],
            source: Pin::directory(&source)?,
            digest: Sha256::digest(source.as_os_str().as_encoded_bytes()).iter()
                .map(|byte| format!("{byte:02x}")).collect(),
            reservations: Pin::directory(&reservations)?,
            cleanup: None,
            base: base.to_owned(),
        })
    }

    fn pins(&self) -> impl Iterator<Item = &Pin> {
        [&self.control, &self.source, &self.reservations, &self.owner, &self.admission, &self.activity]
            .into_iter().chain(&self.homes).chain(&self.stores)
    }

    fn binding(&self) -> Result<Vec<(u64, u64)>> {
        self.pins().map(|pin| {
            let m = pin.file.metadata()?;
            Ok((m.dev(), m.ino()))
        }).collect()
    }

    fn verify(&self) -> Result<()> {
        for pin in self.pins() {
            pin.check()?;
        }
        // The entire store set is fixed by the harness. Never follow extra
        // routes or discover stores from the caller's environment.
        ensure!(metadata(&self.homes[0].path.join("stores.json"))?.is_none());
        Ok(())
    }

    // All journal access after initialization takes the admission mutex.
    fn load(&self) -> Result<Journal> {
        self.verify()?;
        let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.control.entry("state"))?;
        let m = f.metadata()?;
        ensure!(m.is_file() && m.nlink() == 1 && m.len() <= 65536);
        let mut bytes = Vec::new();
        f.take(65537).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == m.len());
        let state: Journal = serde_json::from_slice(&bytes)?;
        ensure!(state.binding == self.binding()?);
        Ok(state)
    }

    fn save(&self, state: &Journal) -> Result<()> {
        self.verify()?;
        let bytes = serde_json::to_vec(state)?;
        ensure!(bytes.len() <= 65536);
        let temp = format!("{}.tmp", uuid::Uuid::new_v4());
        let mut f = self.control.create(&temp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(self.control.entry(&temp), self.control.entry("state"))?;
        self.control.file.sync_all()?;
        Ok(())
    }

    fn allowed(&self, state: &Journal, path: &Path) -> Result<()> {
        ensure!(state.open());
        valid_path(path)?;
        ensure!(path.starts_with(&self.base));
        let host = metadata(&self.reservations.entry(&self.digest))?.is_some();
        let local = metadata(&self.source.entry(".gmax-private"))?.is_some();
        if state.phase == Phase::Protected {
            ensure!(host && local);
        }
        if host || local {
            ensure!(!Source::open(&self.source.path)?.matches(path, false)?);
        }
        Ok(())
    }

    fn admit(&self, home: usize, path: &Path, queued: Option<Id>) -> Result<Work<'_>> {
        let _mutex = self.admission.exclusive()?;
        let mut state = self.load()?;
        self.allowed(&state, path)?;
        ensure!(queued.is_none_or(|g| g == state.generation));
        let activity = self.activity.contender()?;
        activity.try_lock_shared()?;
        let store = self.stores.get(home).context("unknown store")?.contender()?;
        store.try_lock_shared()?;
        let id = nonce();
        ensure!(state.active.insert(id));
        self.save(&state)?;
        Ok(Work { rig: self, id, generation: state.generation, path: path.to_owned(), _store: store, _activity: activity })
    }

    async fn preflight(&self) -> Result<()> {
        self.verify()?;
        let report = inspect(&self.source.path, &self.homes[0].path, Some(&self.homes[1].path)).await;
        let checks = &report["checks"];
        ensure!(report["canEnroll"] == false && report["state"] == "unverified");
        ensure!(checks["source"] == "available" && checks["ordinaryStores"] == "inspected");
        for key in ["registrationOverlap", "indexedRows", "writerMarkers"] {
            ensure!(checks[key] == "noneObserved", "ordinary store conflict or unknown coverage");
        }
        self.verify()
    }

    async fn begin(&self) -> Result<Owner<'_>> {
        let owner = self.owner.exclusive()?;
        {
            let _mutex = self.admission.exclusive()?;
            ensure!(self.load()?.phase == Phase::Open);
        }
        self.preflight().await?;
        let _mutex = self.admission.exclusive()?;
        let mut state = self.load()?;
        ensure!(state.phase == Phase::Open);
        state.phase = Phase::Closing;
        state.generation = nonce();
        self.save(&state)?;
        Ok(Owner { rig: self, generation: state.generation, _owner: owner })
    }

    fn recover(&self, generation: Id) -> Result<Owner<'_>> {
        let owner = self.owner.exclusive()?;
        let _mutex = self.admission.exclusive()?;
        let state = self.load()?;
        ensure!(!state.open() && state.generation == generation);
        Ok(Owner { rig: self, generation, _owner: owner })
    }
}

struct Work<'a> {
    rig: &'a Rig,
    id: Id,
    generation: Id,
    path: PathBuf,
    _store: File,
    _activity: File,
}

impl Work<'_> {
    // Check and submit under one lock. Keep both shared locks until the
    // outcome is known. Call again for each later mutation or response.
    fn dispatch<T>(&self, submit: impl FnOnce() -> T) -> Result<T> {
        let _mutex = self.rig.admission.exclusive()?;
        let state = self.rig.load()?;
        ensure!(state.active.contains(&self.id) && state.generation == self.generation);
        self.rig.allowed(&state, &self.path)?;
        Ok(submit())
    }

    fn complete(self) -> Result<()> {
        let _mutex = self.rig.admission.exclusive()?;
        let mut state = self.rig.load()?;
        ensure!(state.active.remove(&self.id));
        self.rig.save(&state)
    }
}

struct Owner<'a> {
    rig: &'a Rig,
    generation: Id,
    _owner: File,
}

impl<'a> Owner<'a> {
    fn transition(&self, from: Phase, to: Phase) -> Result<()> {
        let _mutex = self.rig.admission.exclusive()?;
        let mut state = self.rig.load()?;
        ensure!(state.generation == self.generation && state.phase == from);
        ensure!(state.active.is_empty(), "participant completion unconfirmed");
        state.phase = to;
        self.rig.save(&state)
    }

    async fn drain(self, bound: Duration) -> Result<Checked<'a>> {
        let rig = self.rig;
        {
            let _mutex = rig.admission.exclusive()?;
            let mut state = rig.load()?;
            ensure!(state.generation == self.generation && !state.open());
            // Recovery must reacquire every lock and repeat the scan, even
            // when a previous owner had already installed both markers.
            state.phase = Phase::Draining;
            rig.save(&state)?;
        }
        let deadline = Instant::now() + bound;
        let activity = rig.activity.contender()?;
        loop {
            match activity.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {
                    ensure!(Instant::now() < deadline, "drain timed out");
                    sleep_until(deadline.min(Instant::now() + Duration::from_millis(5))).await;
                    ensure!(Instant::now() < deadline, "drain timed out");
                }
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        // Fixed store order. These are harness locks, never real store
        // intents. The diagnostic must still reject every external marker.
        let first = rig.stores[0].exclusive()?;
        let second = rig.stores[1].exclusive()?;
        self.transition(Phase::Draining, Phase::Checking)?;
        rig.preflight().await?;
        Ok(Checked { second, first, activity, owner: self })
    }
}

// Dropping at any point before reopen leaves the durable phase closed.
// Fields are released in reverse lock order, coordinator last.
struct Checked<'a> {
    second: File,
    first: File,
    activity: File,
    owner: Owner<'a>,
}

impl Checked<'_> {
    fn verify(&self) -> Result<()> {
        let rig = self.owner.rig;
        rig.verify()?;
        for home in &rig.homes {
            ensure!(!writer_markers(&home.path)?, "foreign writer marker");
        }
        Ok(())
    }

    fn exclude(&self) -> Result<()> {
        let rig = self.owner.rig;
        self.verify()?;
        rig.reservations.reserve(&rig.digest)?;
        rig.source.reserve(".gmax-private")?;
        self.owner.transition(Phase::Checking, Phase::Excluded)
    }

    fn reopen(self) -> Result<()> {
        let rig = self.owner.rig;
        self.verify()?;
        ensure!(metadata(&rig.reservations.entry(&rig.digest))?.is_some());
        ensure!(metadata(&rig.source.entry(".gmax-private"))?.is_some());
        drop(self.second);
        drop(self.first);
        drop(self.activity);
        self.owner.transition(Phase::Excluded, Phase::Protected)
    }
}
