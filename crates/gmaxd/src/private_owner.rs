//! The managed Linux install pins its ordinary home and shares a lock on
//! that directory for the full lifetime of every ordinary process. An owner
//! can acquire exclusive access only after the service and clients drain.
//! The diagnostic command is read-only and needs to work under that lock.
use anyhow::{Context, Result, ensure};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const UNAVAILABLE: &str = "Private owner runtime unavailable.";
const CLOSED: &str = "Ordinary Gmax admission is closed.";

pub fn enter(argv: &[String], named_gmax: bool) -> Result<Option<File>> {
    let cli = if named_gmax {
        Some(argv)
    } else if argv.first().is_some_and(|v| v == "gmax") {
        Some(&argv[1..])
    } else {
        None
    };
    let exe = std::env::current_exe().context(CLOSED)?;
    let bin = exe.parent().context(CLOSED)?;
    let managed = exe.file_name().is_some_and(|f| f.as_encoded_bytes().starts_with(b"gmaxd-private-"));
    let private = cli.is_some_and(|args| args.first().is_some_and(|arg| arg == "private"));
    if !managed && !private { return Ok(None) }
    let home = PathBuf::from(std::env::var_os("HOME").context(CLOSED)?).join(".gmax");
    let dir = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&home).context(CLOSED)?;
    let meta = dir.metadata().context(CLOSED)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0 && meta.uid() == uid && meta.is_dir() && meta.mode() & 0o077 == 0
        && home.canonicalize().ok().as_ref() == Some(&home), CLOSED);
    let app = bin.join("owner");
    let expected = format!("{}:{}\n", meta.dev(), meta.ino());
    ensure!(managed && fs::read_to_string(app.join("home.id")).ok().as_ref() == Some(&expected), CLOSED);
    if private {
        let script = app.join("owner.py");
        for path in [bin, app.as_path(), script.as_path()] {
            let m = path.symlink_metadata().context(UNAVAILABLE)?;
            ensure!(m.uid() == uid && m.mode() & 0o022 == 0 && !m.is_symlink(), UNAVAILABLE);
        }
        let mut command = Command::new("/usr/bin/python3");
        command.args(["-I", "-B"]).arg(script).args(&cli.unwrap()[1..]).env_clear()
            .env("HOME", home.parent().context(CLOSED)?)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
        return Err(command.exec()).context(UNAVAILABLE);
    }
    if cli.is_some_and(|args| matches!(args, [a, b, ..] if a == "storage" && b == "private-preflight")) {
        return Ok(None);
    }
    dir.try_lock_shared().context(CLOSED)?;
    let current = home.symlink_metadata().context(CLOSED)?;
    ensure!(current.is_dir() && current.dev() == meta.dev() && current.ino() == meta.ino()
        && current.uid() == uid && current.mode() & 0o077 == 0
        && home.canonicalize().ok().as_ref() == Some(&home), CLOSED);
    let pending = home.join("private-pending").symlink_metadata();
    ensure!(matches!(pending, Err(error) if error.kind() == ErrorKind::NotFound), CLOSED);
    Ok(Some(dir))
}
