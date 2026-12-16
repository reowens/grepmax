//! An LMDB environment opened as lmdb-js 3.5.12 opens a store (`open.js` and
//! `src/env.cpp` `openEnv`), so a Rust writer and Node readers or writers can
//! share one `meta.lmdb` and its `-lock` file.
//!
//! - 12 databases, 126 readers, a 128 KB starting map (the C library grows
//!   it), free-space options 50,000 and 75,000, file mode 0664;
//! - flags: no subfolder (the path has an extension), thread-local storage
//!   off, and for a writable store overlapping sync with the previous
//!   snapshot, as lmdb-js sets on Linux. Without overlapping sync a writer
//!   could reuse pages that the last snapshot Node synced still needs;
//! - write transactions begin with `MDB_NOSYNC` when the environment has
//!   overlapping sync (`writer.cpp`): the commit writes the data, then syncs
//!   and writes the synced meta page itself;
//! - a reader check after opening, and a forced sync before closing an
//!   environment that wrote, as lmdb-js's `closeEnv` does.
//!
//! One environment per file per process, as LMDB requires. A write
//! transaction begins and commits inside one call, on one thread.

use std::ffi::{CStr, CString, c_int, c_uint};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use lmdb_js_sys::*;

fn check(rc: c_int, what: &str) -> Result<()> {
    if rc == MDB_SUCCESS {
        return Ok(());
    }
    let msg = unsafe { CStr::from_ptr(mdb_strerror(rc)) }.to_string_lossy();
    bail!("{what}: {msg} ({rc})")
}

fn val(bytes: &[u8]) -> MDB_val {
    MDB_val { mv_size: bytes.len(), mv_data: bytes.as_ptr() as *mut _ }
}

unsafe fn slice<'a>(v: &MDB_val) -> &'a [u8] {
    if v.mv_size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(v.mv_data as *const u8, v.mv_size) } }
}

pub struct Env {
    env: *mut MDB_env,
    dbi: MDB_dbi,
    overlapping_sync: bool,
    wrote: AtomicBool,
}

// LMDB environments are shared across threads; with MDB_NOTLS a read
// transaction is not tied to a thread, and each write transaction lives
// inside one `write` call.
unsafe impl Send for Env {}
unsafe impl Sync for Env {}

impl Env {
    pub fn open(path: &Path, read_only: bool) -> Result<Self> {
        crate::storage::ordinary(path)?;
        Self::open_path(path, read_only, 0o664)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn open_encrypted(permit: &crate::storage::DatabasePermit<'_>) -> Result<Self> {
        let path = permit.metadata()?;
        let env = Self::open_path(&path, false, 0o600)?;
        permit.check()?;
        Ok(env)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn sync_encrypted(&self) -> Result<()> {
        if self.wrote.load(Ordering::Relaxed) {
            // SAFETY: the supervised worker still owns the environment.
            check(unsafe { mdb_env_sync(self.env, 1) }, "mdb_env_sync")?;
        }
        Ok(())
    }

    fn open_path(path: &Path, read_only: bool, mode: libc::c_uint) -> Result<Self> {
        let c_path = CString::new(path.as_os_str().as_encoded_bytes())?;
        let mut env = ptr::null_mut();
        unsafe {
            check(mdb_env_create(&mut env), "mdb_env_create")?;
            let opened = (|| -> Result<(MDB_dbi, bool)> {
                check(mdb_env_set_maxdbs(env, 12), "mdb_env_set_maxdbs")?;
                check(mdb_env_set_maxreaders(env, 126), "mdb_env_set_maxreaders")?;
                check(mdb_env_set_mapsize(env, 0x20000), "mdb_env_set_mapsize")?;
                check(mdb_env_set_freespace_options(env, 50_000, 75_000), "mdb_env_set_freespace_options")?;
                let mut flags = MDB_NOSUBDIR | MDB_NOTLS;
                if read_only {
                    flags |= MDB_RDONLY;
                } else {
                    flags |= MDB_OVERLAPPINGSYNC | MDB_PREVSNAPSHOT;
                }
                check(mdb_env_open(env, c_path.as_ptr(), flags, mode), "mdb_env_open")?;
                let mut got: c_uint = 0;
                check(mdb_env_get_flags(env, &mut got), "mdb_env_get_flags")?;
                let mut dead = 0;
                check(mdb_reader_check(env, &mut dead), "mdb_reader_check")?;
                let mut txn = ptr::null_mut();
                check(mdb_txn_begin(env, ptr::null_mut(), MDB_RDONLY, &mut txn), "mdb_txn_begin")?;
                let mut dbi = 0;
                let rc = mdb_dbi_open(txn, ptr::null(), 0, &mut dbi);
                mdb_txn_abort(txn);
                check(rc, "mdb_dbi_open")?;
                Ok((dbi, got & MDB_OVERLAPPINGSYNC != 0))
            })();
            match opened {
                Ok((dbi, overlapping_sync)) => Ok(Self { env, dbi, overlapping_sync, wrote: AtomicBool::new(false) }),
                Err(e) => {
                    mdb_env_close(env);
                    Err(e)
                }
            }
        }
    }

    /// Runs `f` inside one read transaction.
    pub fn read<R>(&self, f: impl FnOnce(&Txn) -> Result<R>) -> Result<R> {
        unsafe {
            let mut txn = ptr::null_mut();
            check(mdb_txn_begin(self.env, ptr::null_mut(), MDB_RDONLY, &mut txn), "mdb_txn_begin")?;
            let t = Txn { txn, dbi: self.dbi };
            let out = f(&t);
            mdb_txn_abort(txn);
            out
        }
    }

    /// Runs `f` inside one write transaction and commits it; an error from
    /// `f` aborts it. A commit with no changes is a success.
    pub fn write<R>(&self, f: impl FnOnce(&Txn) -> Result<R>) -> Result<R> {
        unsafe {
            let mut txn = ptr::null_mut();
            let flags = if self.overlapping_sync { MDB_NOSYNC } else { 0 };
            check(mdb_txn_begin(self.env, ptr::null_mut(), flags, &mut txn), "mdb_txn_begin")?;
            let t = Txn { txn, dbi: self.dbi };
            match f(&t) {
                Ok(out) => {
                    let rc = mdb_txn_commit(txn);
                    if rc != MDB_EMPTY_TXN {
                        check(rc, "mdb_txn_commit")?;
                        self.wrote.store(true, Ordering::Relaxed);
                    }
                    Ok(out)
                }
                Err(e) => {
                    mdb_txn_abort(txn);
                    Err(e)
                }
            }
        }
    }

    pub fn stat(&self) -> Result<MDB_stat> {
        self.read(|t| unsafe {
            let mut stat = MDB_stat::default();
            check(mdb_stat(t.txn, t.dbi, &mut stat), "mdb_stat")?;
            Ok(stat)
        })
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        unsafe {
            if self.overlapping_sync && self.wrote.load(Ordering::Relaxed) {
                mdb_env_sync(self.env, 1);
            }
            mdb_env_close(self.env);
        }
    }
}

/// A transaction handle for the main database. Slices it returns are valid
/// only while the transaction is open.
pub struct Txn {
    txn: *mut MDB_txn,
    dbi: MDB_dbi,
}

impl Txn {
    pub fn get(&self, key: &[u8]) -> Result<Option<&[u8]>> {
        let mut k = val(key);
        let mut v = MDB_val { mv_size: 0, mv_data: ptr::null_mut() };
        let rc = unsafe { mdb_get(self.txn, self.dbi, &mut k, &mut v) };
        if rc == MDB_NOTFOUND {
            return Ok(None);
        }
        check(rc, "mdb_get")?;
        Ok(Some(unsafe { slice(&v) }))
    }

    pub fn put(&self, key: &[u8], value: &[u8]) -> Result<()> {
        let mut k = val(key);
        let mut v = val(value);
        check(unsafe { mdb_put(self.txn, self.dbi, &mut k, &mut v, 0) }, "mdb_put")
    }

    /// Removes `key`; `false` when it was not there.
    pub fn del(&self, key: &[u8]) -> Result<bool> {
        let mut k = val(key);
        let rc = unsafe { mdb_del(self.txn, self.dbi, &mut k, ptr::null_mut()) };
        if rc == MDB_NOTFOUND {
            return Ok(false);
        }
        check(rc, "mdb_del")?;
        Ok(true)
    }

    /// Calls `f` with each (key, value) from the first key at or after
    /// `start` (or the first key), in key order, until it returns `false`.
    pub fn range(&self, start: Option<&[u8]>, mut f: impl FnMut(&[u8], &[u8]) -> Result<bool>) -> Result<()> {
        unsafe {
            let mut cursor = ptr::null_mut();
            check(mdb_cursor_open(self.txn, self.dbi, &mut cursor), "mdb_cursor_open")?;
            let walked = (|| {
                let mut k = start.map(val).unwrap_or(MDB_val { mv_size: 0, mv_data: ptr::null_mut() });
                let mut v = MDB_val { mv_size: 0, mv_data: ptr::null_mut() };
                let mut op = if start.is_some() { MDB_SET_RANGE } else { MDB_FIRST };
                loop {
                    let rc = mdb_cursor_get(cursor, &mut k, &mut v, op);
                    if rc == MDB_NOTFOUND {
                        return Ok(());
                    }
                    check(rc, "mdb_cursor_get")?;
                    if !f(slice(&k), slice(&v))? {
                        return Ok(());
                    }
                    op = MDB_NEXT;
                }
            })();
            mdb_cursor_close(cursor);
            walked
        }
    }
}
