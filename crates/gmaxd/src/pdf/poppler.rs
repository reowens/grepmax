//! Native Linux adapter. Both Poppler programs see the same sealed bytes.
//! No source path, working tree, model, network or writable host directory.
use super::layout::{self, Document};
use anyhow::{Context, Result, bail, ensure};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_INPUT: usize = crate::walk::patterns::MAX_PDF_BYTES as usize;
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;
const BWRAP: &str = "/usr/bin/bwrap";
const INFO: &str = "/usr/bin/pdfinfo";
const TEXT: &str = "/usr/bin/pdftotext";

fn memory_file() -> io::Result<File> {
    // SAFETY: static terminated name, new owned fd on success.
    let fd = unsafe { libc::memfd_create(c"gmax-pdf".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 { return Err(io::Error::last_os_error()) }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn seal(file: &File) -> io::Result<()> {
    let flags = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: live memfd, integer flags for F_ADD_SEALS.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn trusted(path: &str) -> bool {
    std::path::Path::new(path).ancestors().all(|p| fs::symlink_metadata(p).is_ok_and(|m| {
        m.uid() == 0 && m.mode() & 0o022 == 0 &&
            if p == std::path::Path::new(path) { m.is_file() && m.mode() & 0o6001 == 1 } else { m.is_dir() }
    }))
}

fn sandbox(program: &str) -> Command {
    let mut cmd = Command::new(BWRAP);
    cmd.env_clear().current_dir("/").args([
        "--unshare-user", "--disable-userns", "--unshare-pid", "--unshare-net",
        "--unshare-uts", "--unshare-ipc", "--new-session", "--die-with-parent",
        "--cap-drop", "ALL", "--clearenv", "--setenv", "LC_ALL", "C",
        "--ro-bind", program, "/tool",
        "--ro-bind", "/usr/lib", "/usr/lib", "--symlink", "usr/lib", "/lib",
        "--ro-bind-try", "/usr/lib64", "/usr/lib64", "--symlink", "usr/lib64", "/lib64",
        "--ro-bind-try", "/usr/share/poppler", "/usr/share/poppler",
        "--ro-bind-try", "/usr/share/fonts", "/usr/share/fonts",
        "--ro-bind-try", "/etc/fonts", "/etc/fonts",
        "--dev", "/dev", "--chdir", "/", "--remount-ro", "/", "--", "/tool",
    ]);
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: after fork only raw system calls, stack data and errno are used.
    // Keep stdio only. Bubblewrap also tears down its PID namespace on death.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                || libc::getppid() != parent
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0 {
                return Err(io::Error::from_raw_os_error(libc::EPERM));
            }
            for (kind, value) in [
                (libc::RLIMIT_CORE, 0), (libc::RLIMIT_CPU, 5), (libc::RLIMIT_AS, 384 * 1024 * 1024),
                (libc::RLIMIT_FSIZE, MAX_OUTPUT), (libc::RLIMIT_NOFILE, 128),
            ] {
                let limit = libc::rlimit { rlim_cur: value as _, rlim_max: value as _ };
                if libc::setrlimit(kind, &limit) != 0 { return Err(io::Error::last_os_error()) }
            }
            Ok(())
        });
    }
    cmd
}

fn check(deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<()> {
    ensure!(!cancelled(), "PDF extraction cancelled.");
    ensure!(Instant::now() < deadline, "PDF extraction timed out.");
    Ok(())
}

fn invoke(mut cmd: Command, input: &mut File, deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<String> {
    check(deadline, cancelled)?;
    input.rewind()?;
    let mut output = memory_file()?;
    let mut child = cmd.stdin(input.try_clone()?).stdout(output.try_clone()?).stderr(Stdio::null())
        .spawn().context("Cannot start the PDF sandbox.")?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !cancelled() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                child.wait().context("Cannot reap the PDF sandbox.")?;
                check(deadline, cancelled)?;
                bail!("PDF sandbox failed.");
            }
        }
    };
    check(deadline, cancelled)?;
    ensure!(status.success(), "PDF tool failed. Check isolation support, document format and password protection.");
    seal(&output)?;
    ensure!(output.metadata()?.len() < MAX_OUTPUT, "PDF output limit exceeded.");
    output.rewind()?;
    let mut text = String::new();
    output.read_to_string(&mut text).context("Invalid PDF tool output.")?;
    Ok(text)
}

pub(super) fn extract(bytes: &[u8], cancelled: impl Fn() -> bool) -> Result<Document> {
    let deadline = Instant::now() + Duration::from_secs(15);
    check(deadline, &cancelled)?;
    ensure!(bytes.len() <= MAX_INPUT && bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF"),
        "Invalid or oversized PDF.");
    // SAFETY: identity getters have no arguments.
    ensure!(unsafe { libc::getuid() != 0 && libc::getuid() == libc::geteuid() }, "Run as an unprivileged user.");
    ensure!([BWRAP, INFO, TEXT].into_iter().all(trusted), "Trusted system Bubblewrap and Poppler tools required.");
    let mut input = memory_file()?;
    input.write_all(bytes)?;
    seal(&input)?;
    let mut info = sandbox(INFO);
    info.args(["-enc", "UTF-8", "-f", "1", "-l"]).arg(layout::MAX_PAGES.to_string()).arg("-");
    let meta = invoke(info, &mut input, deadline, &cancelled)?;
    let angles = layout::rotations(&meta)?;
    let mut text = sandbox(TEXT);
    text.args(["-tsv", "-enc", "UTF-8", "-r", "72", "-f", "1", "-l"])
        .arg(angles.len().to_string()).args(["-", "-"]);
    let tsv = invoke(text, &mut input, deadline, &cancelled)?;
    let doc = layout::parse(&tsv, &angles, crate::chunk::sha256_hex(bytes)).context("Invalid PDF page layout.")?;
    check(deadline, &cancelled)?;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_revoked_input_never_reaches_poppler() {
        assert!(extract(b"%PDF-1.4\nmissing trailer", || false).is_err());
        let error = extract(&super::super::fixture::report(), || true).err().unwrap();
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    #[ignore = "requires a Linux guest with unprivileged Bubblewrap and Poppler"]
    fn synthetic_report_round_trip() {
        let bytes = super::super::fixture::report();
        let doc = extract(&bytes, || false).unwrap();
        assert_eq!(doc.sha256, crate::chunk::sha256_hex(&bytes));
        assert_eq!(doc.page_count, 3);
        assert_eq!(doc.pages.len(), 3);
        for (page, date, value, other_date) in [
            (&doc.pages[0], "2025-03-10", "5.6", "2024-08-15"),
            (&doc.pages[1], "2024-08-15", "5.4", "2025-03-10"),
        ] {
            assert_eq!(page.method, "native_text");
            let tokens: Vec<_> = page.text.split_whitespace().collect();
            for expected in [date, "HbA1c", value, "%", "4.0-5.6"] {
                assert!(tokens.contains(&expected), "missing {expected}");
            }
            assert!(!tokens.contains(&other_date));
        }
        assert!(!doc.pages[0].text.contains("<0.01"));
        let tokens: Vec<_> = doc.pages[1].text.split_whitespace().collect();
        assert!(tokens.windows(2).any(|pair| pair == ["<0.01", "mg/L"]));
        assert_eq!(doc.pages[2].method, "no_native_text");
        assert!(doc.pages[2].text.is_empty());
    }
}
