//! Raw bindings to the liblmdb that lmdb-js 3.5.12 vendors. Prototypes,
//! flag values and error codes are copied from its `lmdb.h`.
//! [`lz4_compress`] is its LZ4's value compression.
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_void};

/// lmdb-js's compression dictionary (`dict/dict.txt`), which an LZ4 value
/// written with `compression: true` is compressed against.
pub const DICT: &[u8] = include_bytes!(env!("LMDB_JS_DICT"));

pub enum MDB_env {}
pub enum MDB_txn {}
pub enum MDB_cursor {}
pub type MDB_dbi = c_uint;

#[repr(C)]
pub struct MDB_val {
    pub mv_size: usize,
    pub mv_data: *mut c_void,
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct MDB_stat {
    pub ms_psize: c_uint,
    pub ms_depth: c_uint,
    pub ms_branch_pages: usize,
    pub ms_leaf_pages: usize,
    pub ms_overflow_pages: usize,
    pub ms_entries: usize,
}

// Environment flags.
pub const MDB_OVERLAPPINGSYNC: c_uint = 0x1000;
pub const MDB_NOSUBDIR: c_uint = 0x4000;
pub const MDB_NOSYNC: c_uint = 0x10000;
pub const MDB_RDONLY: c_uint = 0x20000;
pub const MDB_NOTLS: c_uint = 0x200000;
pub const MDB_NOLOCK: c_uint = 0x400000;
pub const MDB_PREVSNAPSHOT: c_uint = 0x2000000;

// Cursor operations (MDB_cursor_op).
pub const MDB_FIRST: c_int = 0;
pub const MDB_NEXT: c_int = 8;
pub const MDB_SET_RANGE: c_int = 17;

// Return codes.
pub const MDB_SUCCESS: c_int = 0;
pub const MDB_NOTFOUND: c_int = -30798;
pub const MDB_EMPTY_TXN: c_int = -30774;

unsafe extern "C" {
    pub fn mdb_strerror(err: c_int) -> *const c_char;
    pub fn mdb_env_create(env: *mut *mut MDB_env) -> c_int;
    pub fn mdb_env_set_maxdbs(env: *mut MDB_env, dbs: c_uint) -> c_int;
    pub fn mdb_env_set_maxreaders(env: *mut MDB_env, readers: c_uint) -> c_int;
    pub fn mdb_env_set_mapsize(env: *mut MDB_env, size: usize) -> c_int;
    pub fn mdb_env_set_freespace_options(env: *mut MDB_env, max_to_load: c_uint, max_to_retain: c_uint) -> c_int;
    pub fn mdb_env_open(env: *mut MDB_env, path: *const c_char, flags: c_uint, mode: u32) -> c_int;
    pub fn mdb_env_get_flags(env: *mut MDB_env, flags: *mut c_uint) -> c_int;
    pub fn mdb_env_sync(env: *mut MDB_env, force: c_int) -> c_int;
    pub fn mdb_env_close(env: *mut MDB_env);
    pub fn mdb_reader_check(env: *mut MDB_env, dead: *mut c_int) -> c_int;
    pub fn mdb_txn_begin(env: *mut MDB_env, parent: *mut MDB_txn, flags: c_uint, txn: *mut *mut MDB_txn) -> c_int;
    pub fn mdb_txn_commit(txn: *mut MDB_txn) -> c_int;
    pub fn mdb_txn_abort(txn: *mut MDB_txn);
    pub fn mdb_txn_id(txn: *mut MDB_txn) -> usize;
    pub fn mdb_dbi_open(txn: *mut MDB_txn, name: *const c_char, flags: c_uint, dbi: *mut MDB_dbi) -> c_int;
    pub fn mdb_stat(txn: *mut MDB_txn, dbi: MDB_dbi, stat: *mut MDB_stat) -> c_int;
    pub fn mdb_get(txn: *mut MDB_txn, dbi: MDB_dbi, key: *mut MDB_val, data: *mut MDB_val) -> c_int;
    pub fn mdb_put(txn: *mut MDB_txn, dbi: MDB_dbi, key: *mut MDB_val, data: *mut MDB_val, flags: c_uint) -> c_int;
    pub fn mdb_del(txn: *mut MDB_txn, dbi: MDB_dbi, key: *mut MDB_val, data: *mut MDB_val) -> c_int;
    pub fn mdb_cursor_open(txn: *mut MDB_txn, dbi: MDB_dbi, cursor: *mut *mut MDB_cursor) -> c_int;
    pub fn mdb_cursor_close(cursor: *mut MDB_cursor);
    pub fn mdb_cursor_get(cursor: *mut MDB_cursor, key: *mut MDB_val, data: *mut MDB_val, op: c_int) -> c_int;
}

unsafe extern "C" {
    fn lmdbjs_lz4_bound(size: c_int) -> c_int;
    fn lmdbjs_lz4_compress(
        dict: *const c_char,
        dict_size: c_int,
        src: *const c_char,
        src_size: c_int,
        dst: *mut c_char,
        dst_capacity: c_int,
    ) -> c_int;
}

/// lmdb-js's LZ4 block compression of `src` against `dict`, with its own
/// copy of LZ4 and acceleration 1: the bytes `Compression::compress` writes
/// after its header. `None` when LZ4 cannot compress it.
pub fn lz4_compress(dict: &[u8], src: &[u8]) -> Option<Vec<u8>> {
    let src_size = c_int::try_from(src.len()).ok()?;
    let dict_size = c_int::try_from(dict.len()).ok()?;
    let bound = unsafe { lmdbjs_lz4_bound(src_size) };
    if bound <= 0 {
        return None;
    }
    let mut out = vec![0u8; bound as usize];
    let written = unsafe {
        lmdbjs_lz4_compress(
            dict.as_ptr().cast(),
            dict_size,
            src.as_ptr().cast(),
            src_size,
            out.as_mut_ptr().cast(),
            bound,
        )
    };
    if written <= 0 {
        return None;
    }
    out.truncate(written as usize);
    Some(out)
}
