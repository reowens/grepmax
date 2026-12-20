//! Native Linux adapter. Every helper sees the same sealed bytes: Poppler's
//! programs the PDF, Tesseract the page Poppler rendered.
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
/// A rendered page: a grayscale PNG, bounded in pixels by `RASTER_PIXELS`.
const MAX_RASTER: u64 = 64 * 1024 * 1024;
/// The longest side of a rendered page, in pixels: 300 dpi on a letter or
/// A4 page, smaller for anything larger.
const RASTER_PIXELS: f64 = 3508.0;
const RASTER_DPI: f64 = 300.0;
/// Fewer visible characters than this on a page is no text: a scan with a
/// stamp, a fax header or a page number still gets OCR.
pub(super) const OCR_BELOW_CHARS: usize = 16;

/// A program PDF indexing runs, and the package that provides it.
#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub name: &'static str,
    pub path: &'static str,
    pub package: &'static str,
}

pub const BWRAP: Tool = Tool { name: "bwrap", path: "/usr/bin/bwrap", package: "bubblewrap" };
pub const INFO: Tool = Tool { name: "pdfinfo", path: "/usr/bin/pdfinfo", package: "poppler-utils" };
pub const TEXT: Tool = Tool { name: "pdftotext", path: "/usr/bin/pdftotext", package: "poppler-utils" };
pub const RASTER: Tool = Tool { name: "pdftoppm", path: "/usr/bin/pdftoppm", package: "poppler-utils" };
pub const OCR: Tool = Tool { name: "tesseract", path: "/usr/bin/tesseract", package: "tesseract-ocr" };

/// What every PDF needs, and what a page without text needs besides.
pub const TEXT_TOOLS: [Tool; 3] = [BWRAP, INFO, TEXT];
pub const OCR_TOOLS: [Tool; 2] = [RASTER, OCR];

/// Where distributions put Tesseract's language data.
const TESSDATA: &[&str] = &[
    "/usr/share/tesseract-ocr/5/tessdata",
    "/usr/share/tesseract-ocr/4.00/tessdata",
    "/usr/share/tessdata",
];

/// A tool PDF indexing needs is missing or unusable. The message is one line
/// naming the tool and the package to install.
#[derive(Debug)]
pub struct MissingTool(pub String);

impl std::fmt::Display for MissingTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MissingTool {}

/// The document itself cannot be indexed (malformed, oversized, encrypted,
/// too many pages): it is skipped until it changes, not retried.
#[derive(Debug)]
pub struct Unsupported(pub String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unsupported {}

/// The one line for `tool` when it is missing or not a trusted system
/// program; `None` when it is usable.
pub fn tool_problem(tool: &Tool) -> Option<String> {
    if fs::metadata(tool.path).is_err() {
        return Some(format!(
            "PDF indexing needs {}, which is missing ({}): install the {} package.",
            tool.name, tool.path, tool.package
        ));
    }
    if !trusted(tool.path) {
        return Some(format!(
            "PDF indexing needs {} at {} to be a root-owned system program no one else can write: reinstall the {} package.",
            tool.name, tool.path, tool.package
        ));
    }
    None
}

/// The language data directory, from `dirs`, that holds `eng.traineddata`.
fn tessdata_in(dirs: &[&'static str]) -> Option<&'static str> {
    dirs.iter().copied().find(|dir| {
        let data = format!("{dir}/eng.traineddata");
        fs::metadata(&data).is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
    })
}

pub fn tessdata() -> Option<&'static str> {
    tessdata_in(TESSDATA)
}

pub const ENG_MISSING: &str =
    "PDF OCR needs Tesseract's English data (eng.traineddata), which is missing: install the tesseract-ocr-eng package.";

/// Every problem with `tools`, and with the English data when `ocr`.
pub fn problems(tools: &[Tool], ocr: bool) -> Vec<String> {
    let mut out: Vec<String> = tools.iter().filter_map(tool_problem).collect();
    if ocr && tessdata().is_none() {
        out.push(ENG_MISSING.into());
    }
    out
}

/// The tools a scanned page needs: `Err` with the first problem's line.
fn ocr_ready(tools: &[Tool]) -> Result<&'static str, MissingTool> {
    if let Some(problem) = problems(tools, true).into_iter().next() {
        return Err(MissingTool(problem));
    }
    Ok(tessdata().expect("checked above"))
}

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

/// A helper's resource limits.
#[derive(Clone, Copy)]
struct Limits {
    cpu_seconds: u64,
    address_space: u64,
    output: u64,
}

const TEXT_LIMITS: Limits = Limits { cpu_seconds: 5, address_space: 384 * 1024 * 1024, output: MAX_OUTPUT };
const RASTER_LIMITS: Limits = Limits { cpu_seconds: 30, address_space: 768 * 1024 * 1024, output: MAX_RASTER };
const OCR_LIMITS: Limits = Limits { cpu_seconds: 90, address_space: 1536 * 1024 * 1024, output: MAX_OUTPUT };

fn sandbox(program: &str, limits: Limits, data: Option<&str>) -> Command {
    let mut cmd = Command::new(BWRAP.path);
    cmd.env_clear().current_dir("/").args([
        "--unshare-user", "--disable-userns", "--unshare-pid", "--unshare-net",
        "--unshare-uts", "--unshare-ipc", "--new-session", "--die-with-parent",
        "--cap-drop", "ALL", "--clearenv", "--setenv", "LC_ALL", "C",
        "--setenv", "OMP_THREAD_LIMIT", "1",
        "--ro-bind", program, "/tool",
        "--ro-bind", "/usr/lib", "/usr/lib", "--symlink", "usr/lib", "/lib",
        "--ro-bind-try", "/usr/lib64", "/usr/lib64", "--symlink", "usr/lib64", "/lib64",
        "--ro-bind-try", "/usr/share/poppler", "/usr/share/poppler",
        "--ro-bind-try", "/usr/share/fonts", "/usr/share/fonts",
        "--ro-bind-try", "/etc/fonts", "/etc/fonts",
        "--ro-bind-try", "/var/cache/fontconfig", "/var/cache/fontconfig",
    ]);
    if let Some(dir) = data {
        cmd.args(["--ro-bind", dir, dir]);
    }
    cmd.args(["--dev", "/dev", "--chdir", "/", "--remount-ro", "/", "--", "/tool"]);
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
                (libc::RLIMIT_CORE, 0), (libc::RLIMIT_CPU, limits.cpu_seconds),
                (libc::RLIMIT_AS, limits.address_space),
                (libc::RLIMIT_FSIZE, limits.output), (libc::RLIMIT_NOFILE, 128),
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

/// Run `cmd` on `input`; its output, sealed and rewound.
fn run(mut cmd: Command, input: &mut File, max_output: u64, deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<File> {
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
    ensure!(output.metadata()?.len() < max_output, "PDF output limit exceeded.");
    output.rewind()?;
    Ok(output)
}

fn invoke(cmd: Command, input: &mut File, deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<String> {
    let mut output = run(cmd, input, MAX_OUTPUT, deadline, cancelled)?;
    let mut text = String::new();
    output.read_to_string(&mut text).context("Invalid PDF tool output.")?;
    Ok(text)
}

/// The sealed PDF, for every helper that reads it.
pub(super) struct Sealed(File);

pub(super) fn extract(bytes: &[u8], cancelled: impl Fn() -> bool) -> Result<Document> {
    extract_sealed(bytes, cancelled).map(|(doc, _)| doc)
}

/// Native text, page by page, and the sealed bytes a page's OCR renders.
pub(super) fn extract_sealed(bytes: &[u8], cancelled: impl Fn() -> bool) -> Result<(Document, Sealed)> {
    let deadline = Instant::now() + Duration::from_secs(15);
    check(deadline, &cancelled)?;
    if !(bytes.len() <= MAX_INPUT && bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF")) {
        return Err(Unsupported("Invalid or oversized PDF.".into()).into());
    }
    // SAFETY: identity getters have no arguments.
    ensure!(unsafe { libc::getuid() != 0 && libc::getuid() == libc::geteuid() }, "Run as an unprivileged user.");
    if let Some(problem) = problems(&TEXT_TOOLS, false).into_iter().next() {
        return Err(MissingTool(problem).into());
    }
    let mut input = memory_file()?;
    input.write_all(bytes)?;
    seal(&input)?;
    let mut info = sandbox(INFO.path, TEXT_LIMITS, None);
    info.args(["-enc", "UTF-8", "-f", "1", "-l"]).arg(layout::MAX_PAGES.to_string()).arg("-");
    let meta = invoke(info, &mut input, deadline, &cancelled)?;
    let angles = layout::rotations(&meta).map_err(|e| Unsupported(e.to_string()))?;
    let mut text = sandbox(TEXT.path, TEXT_LIMITS, None);
    text.args(["-tsv", "-enc", "UTF-8", "-r", "72", "-f", "1", "-l"])
        .arg(angles.len().to_string()).args(["-", "-"]);
    let tsv = invoke(text, &mut input, deadline, &cancelled)?;
    let doc = layout::parse(&tsv, &angles, crate::chunk::sha256_hex(bytes)).context("Invalid PDF page layout.")?;
    check(deadline, &cancelled)?;
    Ok((doc, Sealed(input)))
}

/// OCR one page: Poppler renders it to a grayscale PNG, Tesseract reads it.
/// `tools` are the renderer and the reader (`OCR_TOOLS`); `Err(MissingTool)`
/// when one of them, or the English data, is missing.
pub(super) fn ocr_page(pdf: &mut Sealed, page: &layout::Page, tools: &[Tool], cancelled: &impl Fn() -> bool) -> Result<String> {
    let data = ocr_ready(tools)?;
    let [raster_tool, ocr_tool] = [tools[0], tools[1]];
    let deadline = Instant::now() + Duration::from_secs(120);
    let n = page.page.to_string();
    let mut raster = sandbox(raster_tool.path, RASTER_LIMITS, None);
    raster.args(["-f", &n, "-l", &n, "-gray", "-png", "-singlefile"]);
    let long_side = page.width.max(page.height) / 72.0 * RASTER_DPI;
    if long_side > RASTER_PIXELS {
        raster.args(["-scale-to", &(RASTER_PIXELS as u32).to_string()]);
    } else {
        raster.args(["-r", &(RASTER_DPI as u32).to_string()]);
    }
    raster.arg("-");
    let mut image = run(raster, &mut pdf.0, MAX_RASTER, deadline, cancelled)?;
    let mut reader = sandbox(ocr_tool.path, OCR_LIMITS, Some(data));
    reader.args(["stdin", "stdout", "-l", "eng", "--psm", "3", "--tessdata-dir", data]);
    let text = invoke(reader, &mut image, deadline, cancelled)?;
    Ok(text.chars().filter(|c| !c.is_control() || *c == '\n').collect())
}

/// Whether Bubblewrap can start an isolated helper here (user namespaces
/// allowed): `None` when it can, else the line naming the problem.
pub fn sandbox_problem() -> Option<String> {
    if let Some(problem) = tool_problem(&BWRAP).or_else(|| tool_problem(&INFO)) {
        return Some(problem);
    }
    let mut probe = sandbox(INFO.path, TEXT_LIMITS, None);
    probe.arg("-v");
    let ok = probe.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    (!ok).then(|| "PDF indexing cannot start its bwrap sandbox: unprivileged user namespaces must be allowed (bubblewrap).".into())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The tools these tests run, present and trusted on this host.
    pub fn host_has(tools: &[Tool], ocr: bool) -> bool {
        let missing = problems(tools, ocr);
        if !missing.is_empty() {
            eprintln!("skipped: {}", missing.join(" "));
        }
        missing.is_empty() && (tools.is_empty() || sandbox_problem().is_none())
    }

    #[test]
    fn malformed_or_revoked_input_never_reaches_poppler() {
        let error = extract(b"%PDF-1.4\nmissing trailer", || false).err().unwrap();
        assert!(error.downcast_ref::<Unsupported>().is_some());
        let error = extract(&super::super::fixture::report(), || true).err().unwrap();
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    fn a_missing_tool_is_one_line_naming_the_tool_and_its_package() {
        let gone = Tool { name: "tesseract", path: "/nonexistent/gmax-test/tesseract", package: "tesseract-ocr" };
        let lines = problems(&[gone, BWRAP], false);
        let line = lines.iter().find(|l| l.contains("tesseract")).expect("the missing tool is reported");
        assert_eq!(
            line,
            "PDF indexing needs tesseract, which is missing (/nonexistent/gmax-test/tesseract): install the tesseract-ocr package."
        );
        assert!(!line.contains('\n'));
        // A program anyone can write is refused as untrusted, not run.
        let dir = std::env::temp_dir().join(format!("gmax-pdf-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&dir).unwrap();
        let fake = dir.join("pdftoppm");
        fs::write(&fake, "#!/bin/sh\n").unwrap();
        let path: &'static str = Box::leak(fake.to_str().unwrap().to_owned().into_boxed_str());
        let untrusted = tool_problem(&Tool { name: "pdftoppm", path, package: "poppler-utils" }).unwrap();
        assert!(untrusted.contains("pdftoppm") && untrusted.contains("poppler-utils") && untrusted.contains("root-owned"));
        fs::remove_dir_all(dir).unwrap();
        assert!(tessdata_in(&["/nonexistent/gmax-test/tessdata"]).is_none());
        assert!(ENG_MISSING.contains("tesseract-ocr-eng"));
    }

    #[test]
    fn synthetic_report_round_trip() {
        if !host_has(&TEXT_TOOLS, false) {
            return;
        }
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
