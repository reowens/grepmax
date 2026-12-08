//! A read-only cursor over the main database of an lmdb-js environment,
//! through the C library that build.rs compiles from lmdb-js's sources.
//! Prototypes and flag values come from lmdb-js's vendored lmdb.h.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr;

use anyhow::{Result, bail};

#[repr(C)]
struct MdbVal {
    mv_size: usize,
    mv_data: *mut c_void,
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct MdbStat {
    pub ms_psize: c_uint,
    pub ms_depth: c_uint,
    pub ms_branch_pages: usize,
    pub ms_leaf_pages: usize,
    pub ms_overflow_pages: usize,
    pub ms_entries: usize,
}

enum MdbEnv {}
enum MdbTxn {}
enum MdbCursor {}

const MDB_NOSUBDIR: c_uint = 0x4000;
const MDB_RDONLY: c_uint = 0x20000;
const MDB_NOLOCK: c_uint = 0x400000;
const MDB_FIRST: c_int = 0;
const MDB_NEXT: c_int = 8;
const MDB_NOTFOUND: c_int = -30798;

unsafe extern "C" {
    fn mdb_strerror(err: c_int) -> *const c_char;
    fn mdb_env_create(env: *mut *mut MdbEnv) -> c_int;
    fn mdb_env_set_maxdbs(env: *mut MdbEnv, dbs: c_uint) -> c_int;
    fn mdb_env_open(env: *mut MdbEnv, path: *const c_char, flags: c_uint, mode: u32) -> c_int;
    fn mdb_env_close(env: *mut MdbEnv);
    fn mdb_txn_begin(
        env: *mut MdbEnv,
        parent: *mut MdbTxn,
        flags: c_uint,
        txn: *mut *mut MdbTxn,
    ) -> c_int;
    fn mdb_txn_abort(txn: *mut MdbTxn);
    fn mdb_dbi_open(txn: *mut MdbTxn, name: *const c_char, flags: c_uint, dbi: *mut c_uint) -> c_int;
    fn mdb_stat(txn: *mut MdbTxn, dbi: c_uint, stat: *mut MdbStat) -> c_int;
    fn mdb_cursor_open(txn: *mut MdbTxn, dbi: c_uint, cursor: *mut *mut MdbCursor) -> c_int;
    fn mdb_cursor_close(cursor: *mut MdbCursor);
    fn mdb_cursor_get(cursor: *mut MdbCursor, key: *mut MdbVal, data: *mut MdbVal, op: c_int) -> c_int;
}

fn check(rc: c_int, what: &str) -> Result<()> {
    if rc == 0 {
        return Ok(());
    }
    let msg = unsafe { CStr::from_ptr(mdb_strerror(rc)) }.to_string_lossy();
    bail!("{what}: {msg} ({rc})")
}

/// Opens the environment read-only. `no_lock` skips the lock file, which is
/// safe only for a quiescent copy; a reader beside a live writer must take a
/// reader slot in the shared `<file>-lock`, whose format must match lmdb-js's.
pub struct Env {
    env: *mut MdbEnv,
}

impl Env {
    pub fn open_read_only(path: &Path, no_lock: bool) -> Result<Self> {
        let c_path = CString::new(path.as_os_str().as_encoded_bytes())?;
        let mut env = ptr::null_mut();
        unsafe {
            check(mdb_env_create(&mut env), "mdb_env_create")?;
            let opened = (|| {
                check(mdb_env_set_maxdbs(env, 12), "mdb_env_set_maxdbs")?;
                let flags = MDB_RDONLY | MDB_NOSUBDIR | if no_lock { MDB_NOLOCK } else { 0 };
                check(mdb_env_open(env, c_path.as_ptr(), flags, 0o644), "mdb_env_open")
            })();
            if let Err(e) = opened {
                mdb_env_close(env);
                return Err(e);
            }
        }
        Ok(Self { env })
    }

    /// Calls `f` with every (key, value) of the main database, in key order,
    /// inside one read transaction. Slices are valid only during the call.
    pub fn for_each(&self, mut f: impl FnMut(&[u8], &[u8]) -> Result<()>) -> Result<MdbStat> {
        unsafe {
            let mut txn = ptr::null_mut();
            check(mdb_txn_begin(self.env, ptr::null_mut(), MDB_RDONLY, &mut txn), "mdb_txn_begin")?;
            let result = (|| {
                let mut dbi = 0;
                check(mdb_dbi_open(txn, ptr::null(), 0, &mut dbi), "mdb_dbi_open")?;
                let mut stat = MdbStat::default();
                check(mdb_stat(txn, dbi, &mut stat), "mdb_stat")?;
                let mut cursor = ptr::null_mut();
                check(mdb_cursor_open(txn, dbi, &mut cursor), "mdb_cursor_open")?;
                let walked = (|| {
                    let mut key = MdbVal { mv_size: 0, mv_data: ptr::null_mut() };
                    let mut val = MdbVal { mv_size: 0, mv_data: ptr::null_mut() };
                    let mut op = MDB_FIRST;
                    loop {
                        let rc = mdb_cursor_get(cursor, &mut key, &mut val, op);
                        if rc == MDB_NOTFOUND {
                            return Ok(());
                        }
                        check(rc, "mdb_cursor_get")?;
                        f(
                            std::slice::from_raw_parts(key.mv_data as *const u8, key.mv_size),
                            std::slice::from_raw_parts(val.mv_data as *const u8, val.mv_size),
                        )?;
                        op = MDB_NEXT;
                    }
                })();
                mdb_cursor_close(cursor);
                walked.map(|_| stat)
            })();
            mdb_txn_abort(txn);
            result
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        unsafe { mdb_env_close(self.env) }
    }
}
