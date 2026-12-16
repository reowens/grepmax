//! Inspect the existing parent for a future encrypted store. Never create a
//! probe file, invoke fscrypt, start a runtime or consult Gmax configuration.
use serde_json::{Value, json};

const USAGE: &str = "Usage: gmax storage preflight <existing-parent> [--json]";
const STATES: [&str; 4] = ["unsupported", "blocked", "unavailable", "unknown"];

fn report() -> Value {
    json!({
        "schemaVersion": 1, "provider": "fscrypt-v2", "state": "unknown",
        "checks": {}, "availableBytes": null, "device": null, "mountId": null,
        "policyVersion": null, "keyState": "unknown"
    })
}

fn check(out: &mut Value, name: &str, state: &str, detail: &str) {
    out["checks"][name] = json!({"state": state, "detail": detail});
}

fn finish(out: &mut Value) -> i32 {
    let checks = out["checks"].as_object().unwrap();
    let complete = ["destination", "space", "filesystem", "identity", "policy", "tool", "configuration", "setup"]
        .iter().all(|name| checks.get(*name).is_some_and(|c| c["state"] == "ok"));
    let state = STATES.into_iter()
        .find(|s| checks.values().any(|c| c["state"].as_str() == Some(*s)))
        .unwrap_or(if complete { "candidate" } else { "unknown" });
    out["state"] = json!(state);
    if state == "candidate" { 0 } else { 1 }
}

pub fn run(args: &[String]) -> i32 {
    let json_output = args.iter().any(|s| s == "--json");
    let paths: Vec<_> = args.iter().filter(|s| s.as_str() != "--json").collect();
    if matches!(args, [a] if a == "--help" || a == "-h") {
        println!("{USAGE}\nInspect an existing owner-only parent without creating or unlocking a store.");
        return 0;
    }
    if paths.len() != 1 || args.len() > 2 || paths[0].is_empty() || paths[0].starts_with('-') {
        eprintln!("{USAGE}");
        return 2;
    }
    let mut out = report();
    #[cfg(target_os = "linux")]
    linux::inspect(std::path::Path::new(paths[0]), &mut out);
    #[cfg(not(target_os = "linux"))]
    check(&mut out, "platform", "unsupported", "The first provider requires Linux.");
    let code = finish(&mut out);
    if json_output {
        println!("{out}");
    } else {
        println!("Linux fscrypt v2 preflight: {}", out["state"].as_str().unwrap());
        for (name, c) in out["checks"].as_object().unwrap() {
            println!("  {name} [{}] {}", c["state"].as_str().unwrap(), c["detail"].as_str().unwrap());
        }
        if let Some(bytes) = out["availableBytes"].as_u64() {
            println!("  Available bytes: {bytes}");
        }
        if let Some(device) = out["device"].as_str() {
            println!("  Device: {device}   Mount ID: {}", out["mountId"]);
        }
        if !out["policyVersion"].is_null() {
            println!("  Policy version: {}   Key: {}", out["policyVersion"], out["keyState"].as_str().unwrap());
        }
        println!("Read-only inspection. Policy creation, unlock and closure remain unverified.");
    }
    code
}

#[cfg(target_os = "linux")]
pub(super) mod linux {
    use crate::storage::kernel::{self, Key};
    use super::*;
    use std::ffi::{CString, OsString};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Path, PathBuf};

    // Open each component relative to the pinned parent. O_NOFOLLOW on the
    // final name alone would accept an alias earlier in the path.
    pub(crate) fn open_parent(path: &Path) -> io::Result<File> {
        let absolute = std::path::absolute(path)?;
        let mut dir = File::open("/")?;
        let mut parts = absolute.components().peekable();
        while let Some(part) = parts.next() {
            let name = match part {
                Component::RootDir | Component::CurDir => continue,
                Component::Normal(name) => CString::new(name.as_bytes())?,
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            };
            let mode = if parts.peek().is_some() { libc::O_PATH } else { libc::O_RDONLY };
            // SAFETY: the parent fd and terminated name live through openat.
            let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), mode | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
            if fd < 0 { return Err(io::Error::last_os_error()) }
            // SAFETY: openat returned a new owned descriptor.
            dir = unsafe { File::from_raw_fd(fd) };
        }
        Ok(dir)
    }

    // Kernel mountinfo escapes space, tab, newline and backslash in paths.
    fn mount_path(field: &str) -> Option<PathBuf> {
        let mut bytes = field.bytes();
        let mut result = Vec::new();
        while let Some(b) = bytes.next() {
            result.push(if b == b'\\' {
                match [bytes.next()?, bytes.next()?, bytes.next()?] {
                    [b'0', b'4', b'0'] => b' ',
                    [b'0', b'1', b'1'] => b'\t',
                    [b'0', b'1', b'2'] => b'\n',
                    [b'1', b'3', b'4'] => b'\\',
                    _ => return None,
                }
            } else { b });
        }
        let path = PathBuf::from(OsString::from_vec(result));
        path.is_absolute().then_some(path)
    }

    pub(crate) fn mount_id(dir: &File) -> Option<u64> {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd())).ok()?;
        info.lines().find_map(|l| l.strip_prefix("mnt_id:"))?.trim().parse().ok()
    }

    fn mount(dir: &File, out: &mut Value) -> Option<PathBuf> {
        let id = mount_id(dir)?;
        out["mountId"] = json!(id);
        let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
        let line = mounts.lines().find(|l| l.split_once(' ').is_some_and(|(v, _)| v.parse::<u64>().ok() == Some(id)))?;
        let (before, after) = line.split_once(" - ")?;
        let fields: Vec<_> = before.split_whitespace().collect();
        let dev = dir.metadata().ok()?.dev();
        let device = format!("{}:{}", libc::major(dev), libc::minor(dev));
        if *fields.get(2)? != device { return None }
        out["device"] = json!(device);
        if after.split_whitespace().next()? != "ext4" {
            check(out, "filesystem", "unsupported", "Only a local ext4 filesystem is supported.");
            return None;
        }
        check(out, "filesystem", "ok", "ext4 on the inspected device.");
        if *fields.get(3)? != "/" { return None }
        let root = mount_path(fields.get(4)?)?;
        (fs::metadata(&root).ok()?.dev() == dev).then_some(root)
    }

    fn config_version() -> io::Result<Option<u64>> {
        let file = OpenOptions::new().read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open("/etc/fscrypt.conf")?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 { return Ok(None) }
        let mut data = Vec::new();
        file.take(65537).read_to_end(&mut data)?;
        if data.len() > 65536 { return Ok(None) }
        let config: Value = serde_json::from_slice(&data).map_err(|_| io::ErrorKind::InvalidData)?;
        let Some(options) = config.get("options") else { return Ok(None) };
        let v = &options["policy_version"];
        let v = if v.is_null() { &options["policyVersion"] } else { v };
        Ok(v.as_u64().or_else(|| v.as_str()?.parse().ok()))
    }

    pub(crate) fn tool() -> Option<PathBuf> {
        ["/usr/bin/fscrypt", "/usr/local/bin/fscrypt", "/usr/sbin/fscrypt", "/bin/fscrypt"]
            .iter().filter_map(|p| fs::canonicalize(p).ok()).find(|path| {
                path.ancestors().all(|part| fs::symlink_metadata(part).is_ok_and(|m| {
                    m.uid() == 0 && m.mode() & 0o022 == 0 &&
                        if part == path.as_path() { m.is_file() && m.mode() & 0o6111 == 0o111 } else { m.is_dir() }
                }))
            })
    }

    fn setup(root: Option<&Path>, out: &mut Value) {
        if tool().is_some() {
            check(out, "tool", "ok", "Root-owned fscrypt found in a system location. Version unverified.");
        } else {
            check(out, "tool", "unavailable", "No trusted fscrypt executable found in standard system locations.");
        }
        match config_version() {
            Ok(Some(2)) => check(out, "configuration", "ok", "System configuration selects v2 policies."),
            Ok(Some(_)) => check(out, "configuration", "blocked", "System configuration selects another policy version."),
            Err(e) if e.kind() == io::ErrorKind::NotFound => check(out, "configuration", "unavailable", "Missing system fscrypt configuration."),
            _ => check(out, "configuration", "unknown", "Cannot establish the configured policy version."),
        }
        let Some(root) = root else {
            check(out, "setup", "unknown", "Cannot verify the original filesystem root.");
            return;
        };
        let base = root.join(".fscrypt");
        for path in [base.clone(), base.join("policies"), base.join("protectors")] {
            match fs::symlink_metadata(path) {
                Ok(m) if m.is_dir() => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    check(out, "setup", "unavailable", "Filesystem fscrypt setup directories are missing.");
                    return;
                }
                _ => {
                    check(out, "setup", "unknown", "Cannot verify fscrypt setup directories.");
                    return;
                }
            }
        }
        check(out, "setup", "ok", "Filesystem policy and protector directories exist.");
    }

    fn policy(dir: &File, out: &mut Value) {
        match kernel::policy(dir) {
            Ok(None) => check(out, "policy", "ok", "Extended policy query supported. No inherited policy."),
            Err(e) if matches!(e.raw_os_error(), Some(libc::EOPNOTSUPP | libc::ENOTTY)) =>
                check(out, "policy", "unsupported", "Extended fscrypt policies are unavailable on this kernel or filesystem."),
            Err(_) => check(out, "policy", "unknown", "Cannot determine the parent encryption policy."),
            Ok(Some(p)) => {
                check(out, "policy", "blocked", "Parent already has an encryption policy. Choose a separate parent.");
                out["policyVersion"] = match p[0] {
                    0 => json!(1), 2 => json!(2), _ => Value::Null,
                };
                if p[0] == 2 {
                    out["keyState"] = json!(match kernel::key(dir, &p) {
                        Ok(Key::Absent) => "absent",
                        Ok(Key::Incomplete) => "incompletely_removed",
                        Ok(_) => "present",
                        Err(_) => "unknown",
                    });
                }
            }
        }
    }

    pub(crate) fn candidate(dir: &File) -> bool {
        let mut out = report();
        inspect_dir(dir, &mut out);
        finish(&mut out) == 0
    }

    pub(crate) fn inspect(path: &Path, out: &mut Value) {
        let Ok(dir) = open_parent(path) else {
            check(out, "destination", "unavailable", "Use an existing accessible directory without symlinks or parent traversal.");
            return;
        };
        inspect_dir(&dir, out);
    }

    fn inspect_dir(dir: &File, out: &mut Value) {
        let Ok(meta) = dir.metadata() else {
            check(out, "destination", "unknown", "Cannot inspect directory ownership.");
            return;
        };
        // SAFETY: geteuid has no arguments. faccessat uses a live fd and literal.
        let owned = meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o7777 == 0o700;
        let writable = unsafe { libc::faccessat(dir.as_raw_fd(), c".".as_ptr(), libc::W_OK | libc::X_OK, libc::AT_EACCESS) } == 0;
        if owned && writable {
            check(out, "destination", "ok", "Writable owner-only parent.");
        } else {
            check(out, "destination", "blocked", "Require a writable directory owned by this user with mode 0700.");
        }
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: fstatvfs initializes the buffer on success.
        if unsafe { libc::fstatvfs(dir.as_raw_fd(), stats.as_mut_ptr()) } == 0 {
            let stats = unsafe { stats.assume_init() };
            let available = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
            out["availableBytes"] = json!(available);
            if available == 0 || stats.f_flag & libc::ST_RDONLY != 0 {
                check(out, "space", "blocked", "Read-only filesystem or no available space.");
            } else {
                check(out, "space", "ok", "Free space reported. Required store size is unknown.");
            }
        } else {
            check(out, "space", "unknown", "Cannot read available space.");
        }
        let root = mount(dir, out);
        if out["checks"]["filesystem"].is_null() {
            check(out, "filesystem", "unknown", "Cannot verify the destination mount and device.");
        }
        if out["checks"]["filesystem"]["state"] == "ok" {
            if kernel::fs_uuid(dir).is_ok() && kernel::inode_version(dir).is_ok() {
                check(out, "identity", "ok", "Filesystem UUID and inode generation are available.");
            } else {
                check(out, "identity", "unknown", "Cannot bind recovery to a filesystem UUID and inode generation.");
            }
            policy(dir, out);
        }
        setup(root.as_deref(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_or_failed_check_is_never_a_candidate() {
        let mut out = report();
        assert_eq!(finish(&mut out), 1);
        check(&mut out, "filesystem", "ok", "synthetic");
        check(&mut out, "policy", "unknown", "synthetic");
        assert_eq!(finish(&mut out), 1);
        assert_eq!(out["state"], "unknown");
        check(&mut out, "policy", "blocked", "synthetic");
        assert_eq!(finish(&mut out), 1);
        assert_eq!(out["state"], "blocked");
        check(&mut out, "policy", "ok", "synthetic");
        assert_eq!(finish(&mut out), 1);
        for name in ["destination", "space", "identity", "tool", "configuration", "setup"] {
            check(&mut out, name, "ok", "synthetic");
        }
        assert_eq!(finish(&mut out), 0);
        assert_eq!(out["state"], "candidate");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_or_aliased_parent_is_refused_without_creating_it_or_echoing_paths() {
        let root = std::env::temp_dir().join(format!("gmax-preflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let link = root.join("alias");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        for path in [root.join("missing"), link] {
            let mut out = report();
            linux::inspect(&path, &mut out);
            assert_eq!(finish(&mut out), 1);
            assert_eq!(out["state"], "unavailable");
            assert!(!out.to_string().contains("gmax-preflight-"));
        }
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
