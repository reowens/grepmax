//! The encrypted database is never selected by a path or environment flag.
//! One native worker owns its connections and all engine threads. Its private
//! control socket carries readiness and cancellation only.
use super::access::Access;
use super::layout::{Phase, Record, Store, child, entry, mkdir, owned, read, same_mount, write_new};
use super::super::{MARKER, kernel};
use crate::meta::{self, codec, env::Env};
use crate::write::table::WriteTable;
use anyhow::{Context, Result, ensure};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

#[cfg(gmax_storage_guest)]
mod project;

pub(super) const ROOT: &str = "database";
pub(super) const READY: &str = "database-initialized";

fn identity(id: &str) -> String {
    format!("gmax:shared:database:v1:{id}")
}

pub(super) fn root(home: &File, id: &str) -> Result<File> {
    let dir = child(home, ROOT)?;
    let policy = kernel::policy(home)?.context("Missing encryption policy.")?;
    ensure!(kernel::policy(&dir)? == Some(policy));
    ensure!(read(&dir, MARKER)? == identity(id).as_bytes());
    Ok(dir)
}

// This record is encrypted, but lives above the worker's writable subtree.
// Losing the whole subtree must not turn the next unlock into first use.
fn stamp(home: &File, id: &str) -> Result<String> {
    let dir = root(home, id)?;
    let data = fs::symlink_metadata(entry(&child(&dir, "cache")?, "meta.lmdb"))?;
    ensure!(data.is_file() && data.nlink() == 1 && data.len() > 0);
    let table = child(&child(&dir, "lancedb")?, "chunks.lance")?;
    ensure!(kernel::policy(&table)? == kernel::policy(&dir)?);
    Ok(format!("{}:{}:{}:{}:{}", identity(id), dir.metadata()?.ino(),
        kernel::inode_version(&dir)?, data.ino(), table.metadata()?.ino()))
}

pub(super) fn check_stamp(home: &File, id: &str) -> Result<()> {
    ensure!(read(home, READY)? == stamp(home, id)?.as_bytes(), "Encrypted database identity changed.");
    Ok(())
}

fn present(dir: &File, name: &str) -> Result<bool> {
    match fs::symlink_metadata(entry(dir, name)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Inspect from pinned descriptors. Never follow links or accept another
// mount, even a bind mount on the same block device. Bound startup work.
fn inspect(dir: &File, policy: &kernel::Policy, depth: usize, left: &mut usize, access: &Access<'_>) -> Result<()> {
    ensure!(depth <= 32);
    for item in fs::read_dir(entry(dir, "."))? {
        ensure!(*left > 0, "Encrypted database inventory exceeds the experimental limit.");
        *left -= 1;
        if *left % 64 == 0 { access.verify()? }
        let item = item?;
        let kind = item.file_type()?;
        ensure!(kind.is_dir() || kind.is_file());
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(item.path())?;
        owned(&file, kind.is_dir())?;
        same_mount(dir, &file)?;
        ensure!(kernel::policy(&file)?.as_ref() == Some(policy));
        if kind.is_dir() { inspect(&file, policy, depth + 1, left, access)? }
    }
    Ok(())
}

pub(super) struct Workspace {
    pub(super) dir: File,
    lance: File,
    cache: File,
    pub(super) scratch: File,
    initialized: bool,
}

impl Workspace {
    pub(super) fn prepare(store: &Store, r: &Record, access: &Access<'_>) -> Result<Self> {
        ensure!(r.phase == Phase::Active && r.verified && r.initialized);
        access.verify()?;
        ensure!(meta::store_mutation_denied_reason().is_none(), "Store mutations are suspended.");
        let home = store.home()?;
        meta::assert_fresh_disk_mutation_allowed(&entry(&home, "."))?;
        let initialized = present(&home, READY)?;
        if initialized { check_stamp(&home, &store.id)? }
        if !present(&home, ROOT)? {
            ensure!(!initialized);
            access.verify()?;
            mkdir(&home, ROOT)?;
            let dir = child(&home, ROOT)?;
            ensure!(kernel::policy(&dir)? == r.policy);
            write_new(&dir, MARKER, identity(&store.id).as_bytes())?;
        }
        let dir = root(&home, &store.id)?;
        for item in fs::read_dir(entry(&dir, "."))? {
            let name = item?.file_name();
            ensure!(name == MARKER || name == "lancedb" || name == "cache" || name == "scratch");
        }
        let open = |name| -> Result<File> {
            if !initialized && !present(&dir, name)? {
                access.verify()?;
                mkdir(&dir, name)?;
            }
            child(&dir, name)
        };
        let lance = open("lancedb")?;
        let cache = open("cache")?;
        let scratch = open("scratch")?;
        let workspace = Self { dir, lance, cache, scratch, initialized };
        workspace.inspect(r, access)?;
        workspace.check(store, r, false)?;
        access.verify()?;
        Ok(workspace)
    }

    // Only the supervisor scans files. Opening and closing an LMDB lock
    // file in the worker could release that process's POSIX locks.
    pub(super) fn inspect(&self, r: &Record, access: &Access<'_>) -> Result<()> {
        let policy = r.policy.context("No policy.")?;
        let mut remaining = 100_000;
        inspect(&self.dir, &policy, 0, &mut remaining, access)
    }

    pub(super) fn descriptors(&self) -> [i32; 4] {
        [&self.dir, &self.lance, &self.cache, &self.scratch].map(AsRawFd::as_raw_fd)
    }

    pub(super) fn publish(&self, store: &Store, r: &Record, access: &Access<'_>) -> Result<()> {
        self.inspect(r, access)?;
        self.check(store, r, false)?;
        if !self.initialized {
            let home = store.home()?;
            let receipt = stamp(&home, &store.id)?;
            access.verify()?;
            write_new(&home, READY, receipt.as_bytes())?;
        }
        self.check(store, r, true)?;
        access.verify()
    }

    pub(super) fn check(&self, store: &Store, r: &Record, ready: bool) -> Result<()> {
        let current = root(&store.home()?, &store.id)?;
        ensure!(current.metadata()?.ino() == self.dir.metadata()?.ino());
        for (name, pin) in [("lancedb", &self.lance), ("cache", &self.cache), ("scratch", &self.scratch)] {
            let live = child(&current, name)?;
            ensure!(live.metadata()?.ino() == pin.metadata()?.ino() && kernel::policy(&live)? == r.policy);
        }
        if self.initialized || ready { check_stamp(&store.home()?, &store.id)? }
        Ok(())
    }
}

// Constructed only inside the confined worker. No public constructor,
// arbitrary path parameter, session ID lookup or flag on an ordinary open.
pub(crate) struct DatabasePermit<'a> {
    access: Access<'a>,
    workspace: &'a Workspace,
    store: &'a Store,
    record: &'a Record,
}

impl DatabasePermit<'_> {
    pub(crate) fn check(&self) -> Result<()> {
        self.workspace.check(self.store, self.record, false)?;
        self.access.verify()
    }

    pub(crate) fn before_create(&self) -> Result<()> {
        ensure!(!self.workspace.initialized && !present(&self.store.home()?, READY)?,
            "Refusing to recreate a missing database.");
        meta::assert_fresh_disk_mutation_allowed(&entry(&self.workspace.dir, "."))?;
        self.check()
    }

    pub(crate) fn lance(&self) -> Result<String> {
        self.check()?;
        Ok(entry(&self.workspace.lance, ".").to_string_lossy().into_owned())
    }

    pub(crate) fn metadata(&self) -> Result<PathBuf> {
        self.check()?;
        Ok(entry(&self.workspace.cache, "meta.lmdb"))
    }

    fn open_metadata(&self) -> Result<Env> {
        let env = Env::open_encrypted(self)?;
        let key = codec::meta_key_parts(&["encrypted-shared-v1", "store"])?;
        let expected = codec::encode_scalar(&codec::JsValue::Str(self.store.id.clone()));
        self.check()?;
        if !self.workspace.initialized {
            env.write(|txn| {
                match txn.get(&key)? {
                    Some(value) => ensure!(value == expected.as_slice()),
                    None => txn.put(&key, &expected)?,
                }
                self.before_create() // abort, rather than commit, on revocation
            })?;
            env.sync_encrypted()?;
        }
        self.check()?;
        env.read(|txn| {
            ensure!(txn.get(&key)? == Some(expected.as_slice()));
            Ok(())
        })?;
        self.check()?;
        Ok(env)
    }

    async fn open(&self) -> Result<(Env, WriteTable, crate::store::Store)> {
        let meta = self.open_metadata()?;
        let writer = WriteTable::connect_encrypted(self).await?;
        let reader = crate::store::Store::open_encrypted(self).await?;
        self.check()?;
        if !self.workspace.initialized {
            ensure!(reader.rows == 0, "Unrecognized database contents.");
        }
        Ok((meta, writer, reader))
    }
}

// Keep cancellation outside the operation. Dropping a pending future
// releases its inputs and suppresses delivery of any buffered result.
// Native work may outlive the future, so the supervisor still reaps us.
async fn until_lock<T>(live: &dyn Fn() -> bool, work: impl Future<Output = Result<T>>) -> Result<Option<T>> {
    tokio::select! {
        biased;
        _ = async {
            while live() { tokio::time::sleep(Duration::from_millis(40)).await; }
        } => Ok(None),
        result = work => result.map(|value| live().then_some(value)),
    }
}

pub(super) fn serve(
    store: &Store, record: &Record, workspace: &Workspace,
    live: &dyn Fn() -> bool, mut channel: &UnixStream,
) -> Result<()> {
    let permit = DatabasePermit { access: Access::new(store, record, live), store, record, workspace };
    permit.check()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let Some(handles) = until_lock(live, permit.open()).await? else { return Ok(()) };
        permit.check()?;
        channel.write_all(b"R")?;
        #[cfg(gmax_storage_guest)]
        until_lock(live, project::fixture::exercise(&permit, &handles)).await?;
        while live() { tokio::time::sleep(Duration::from_millis(40)).await; }
        // No other service gets a clone. Release snapshots, then the writer,
        // then the LMDB mapping before teardown of the runtime and process.
        let (meta, writer, reader) = handles;
        drop(reader);
        drop(writer);
        meta.sync_encrypted()?;
        drop(meta);
        Ok(())
    })
}
