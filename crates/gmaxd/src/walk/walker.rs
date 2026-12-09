//! `src/lib/index/walker.ts`: the project walk through file policy. Node's
//! `fs.readdir` goes through libuv's `scandir`, which sorts names by
//! `strcmp`; entries here are sorted by their bytes to give the same order.

use super::node_path::{is_path_within, join, relative, resolve};
use super::policy::{DirStatus, FileStatus, ProjectFilePolicy};
use std::os::unix::ffi::OsStrExt;

#[derive(Debug)]
pub struct WalkState {
    pub root_complete: bool,
    pub protected_paths: Vec<String>,
    pub errors: Vec<(String, String)>,
}

impl Default for WalkState {
    fn default() -> Self {
        WalkState { root_complete: true, protected_paths: Vec::new(), errors: Vec::new() }
    }
}

impl WalkState {
    fn protect(&mut self, path: &str, error: String) {
        if !self.protected_paths.iter().any(|p| p == path) {
            self.protected_paths.push(path.to_string());
        }
        self.errors.push((path.to_string(), error));
    }
}

/// `isPathProtectedByWalkState`.
pub fn is_path_protected(candidate: &str, state: &WalkState) -> bool {
    if !state.root_complete {
        return true;
    }
    state.protected_paths.iter().any(|p| is_path_within(p, candidate))
}

/// Directory entries in `strcmp` order, as libuv's `scandir` returns them.
fn read_dir_sorted(dir: &str) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
    entries.sort_by(|a, b| a.file_name().as_bytes().cmp(b.file_name().as_bytes()));
    Ok(entries)
}

/// `walk(rootDir, { policy, state })`: every indexable file, relative to the
/// root, in Node's order.
pub fn walk(root_dir: &str, policy: &ProjectFilePolicy, state: &mut WalkState, out: &mut dyn FnMut(String) -> bool) {
    let root = resolve(root_dir);
    walk_directory(&root, &root, policy, state, true, out);
}

/// Returns false once `out` asks to stop.
fn walk_directory(
    current: &str,
    root: &str,
    policy: &ProjectFilePolicy,
    state: &mut WalkState,
    is_root: bool,
    out: &mut dyn FnMut(String) -> bool,
) -> bool {
    match policy.classify_directory(current) {
        DirStatus::Error { error, protected_path } => {
            state.protect(&protected_path, error);
            if is_root {
                state.root_complete = false;
            }
            return true;
        }
        DirStatus::Traverse => {}
        _ => {
            if is_root {
                state.root_complete = false;
            }
            return true;
        }
    }
    let entries = match read_dir_sorted(current) {
        Ok(e) => e,
        Err(e) => {
            state.protect(current, e.to_string());
            if is_root {
                state.root_complete = false;
            }
            return true;
        }
    };
    for entry in entries {
        let name = entry.file_name();
        let abs = join(current, &name.to_string_lossy());
        // DirEntry::file_type is the dirent's d_type, falling back to lstat
        // when the filesystem reports none, like Node's Dirent.
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                state.protect(&abs, e.to_string());
                continue;
            }
        };
        if ft.is_dir() {
            if !walk_directory(&abs, root, policy, state, false, out) {
                return false;
            }
            continue;
        }
        if !ft.is_file() {
            match std::fs::symlink_metadata(&abs) {
                Ok(m) if m.is_dir() => {
                    if !walk_directory(&abs, root, policy, state, false, out) {
                        return false;
                    }
                    continue;
                }
                Ok(m) if !m.is_file() => continue,
                Ok(_) => {}
                Err(e) => {
                    state.protect(&abs, e.to_string());
                    continue;
                }
            }
        }
        match policy.classify_file(&abs) {
            FileStatus::Indexable(_) => {
                if !out(relative(root, &abs)) {
                    return false;
                }
            }
            FileStatus::Error { error, protected_path } => state.protect(&protected_path, error),
            _ => {}
        }
    }
    true
}

pub struct WalkedDirectory {
    pub path: String,
    pub depth: usize,
    pub result: DirStatus,
}

/// `walkDirectories`: every directory the walk classifies, subdirectories
/// in name order (JavaScript's default sort, UTF-16 order).
pub fn walk_directories(root_dir: &str, policy: &ProjectFilePolicy, out: &mut dyn FnMut(WalkedDirectory) -> bool) {
    walk_directory_tree(&resolve(root_dir), 0, policy, out);
}

fn walk_directory_tree(
    directory: &str,
    depth: usize,
    policy: &ProjectFilePolicy,
    out: &mut dyn FnMut(WalkedDirectory) -> bool,
) -> bool {
    let result = policy.classify_directory(directory);
    let traverse = result == DirStatus::Traverse;
    if !out(WalkedDirectory { path: directory.to_string(), depth, result }) {
        return false;
    }
    if !traverse {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(directory) else { return true };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for name in names {
        if !walk_directory_tree(&join(directory, &name), depth + 1, policy, out) {
            return false;
        }
    }
    true
}

/// Collect a whole walk, for the `walk` subcommand and tests.
pub fn walk_all(root_dir: &str, policy: &ProjectFilePolicy) -> (Vec<String>, WalkState) {
    let mut state = WalkState::default();
    let mut files = Vec::new();
    walk(root_dir, policy, &mut state, &mut |f| {
        files.push(f);
        true
    });
    (files, state)
}
