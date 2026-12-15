//! Bounded deleted-row maintenance through the native helper Node ships in
//! `dist/vendor/maintenance`: `bounded-runtime.ts` (the qualified manifest,
//! the binary's SHA-256 and its `--capabilities`) and
//! `bounded-maintenance.ts` `runBoundedMaintenance` (the request line, 1
//! nonce acknowledgement after each of `launch`, `ready`,
//! `protected-read-ready` and `reader-drain`, then the `result`).
//!
//! The caller holds the exclusive store lease and is the helper's parent,
//! which the helper accepts as the lease's owner; Node instead pins the
//! helper's pid in the owner file (`pinExclusiveHelper`).

use crate::lease::StoreLease;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// `MAX_BOUNDED_TOTAL_WRITE_BYTES`.
pub const TOTAL_WRITE_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
/// `BOUNDED_FREE_SPACE_MARGIN_BYTES`.
pub const FREE_SPACE_MARGIN_BYTES: u64 = 1024 * 1024 * 1024;
const SOURCE_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
/// The helper's stdout cap, as Node's.
const MAX_OUTPUT_BYTES: usize = 128 * 1024;

pub struct Runtime {
    pub executable: PathBuf,
    /// `incrementalRepairProtocol: 1`: a run asks for `operation: "repair"`.
    pub repair: bool,
    /// `deferredOperationsProtocol: 1`.
    pub deferred: bool,
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn base_env() -> Vec<(String, String)> {
    ["PATH", "HOME", "TMPDIR", "TEMP"].iter().filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v))).collect()
}

/// `verifyBoundedRuntimeAt`: a qualified manifest for this engine, this
/// platform's binary with the manifest's SHA-256, and the capabilities the
/// protocol needs.
pub fn verify_runtime(dir: &Path) -> Result<Runtime> {
    let manifest: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).context("bounded helper manifest")?)?;
    ensure!(
        manifest["schemaVersion"] == 1 && manifest["engine"] == "15.0.0" && manifest["qualified"] == true,
        "Native bounded maintenance is not qualified"
    );
    let platform = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-arm64"
    } else {
        bail!("no qualified bounded maintenance helper for this platform")
    };
    let entry = &manifest["binaries"][platform];
    let file = entry["file"].as_str().context("bounded helper entry")?;
    ensure!(file == format!("gmax-bounded-maintenance-{platform}"), "bounded helper entry");
    let executable = dir.join(file);
    let digest = hex(Sha256::digest(std::fs::read(&executable)?));
    ensure!(Some(digest.as_str()) == entry["sha256"].as_str(), "Native bounded maintenance checksum mismatch");
    let out = Command::new(&executable).arg("--capabilities").env_clear().envs(base_env()).stdin(Stdio::null()).output()?;
    let caps: Value = serde_json::from_slice(out.stdout.trim_ascii()).context("Native bounded maintenance capabilities unverified")?;
    ensure!(
        out.status.success()
            && caps["protocolVersion"] == 1
            && caps["engine"] == "15.0.0"
            && caps["nativeTotalWriteBudgetEnforced"] == true
            && caps["budgetKind"] == "cumulative-writes"
            && caps["protectedReaderProtocol"] == 1,
        "Native bounded maintenance capabilities unverified"
    );
    Ok(Runtime { executable, repair: caps["incrementalRepairProtocol"] == 1, deferred: caps["deferredOperationsProtocol"] == 1 })
}

/// The request line `runBoundedMaintenance` writes.
pub fn request(store_dir: &Path, runtime: &Runtime, lease: &StoreLease, expected_version: u64, action: &str, deferred: &[String]) -> Value {
    let mut r = json!({
        "protocolVersion": 2,
        "action": action,
        "store": store_dir.join("chunks.lance"),
        "expectedVersion": expected_version,
        "totalWriteBudgetBytes": TOTAL_WRITE_BUDGET_BYTES,
        "freeSpaceMarginBytes": FREE_SPACE_MARGIN_BYTES,
        "sourceLimitBytes": SOURCE_LIMIT_BYTES,
        "leaseOwner": lease.paths().intent_owner_file,
        "leaseNonce": lease.owner.nonce,
    });
    if action == "run" && runtime.repair {
        r["operation"] = json!("repair");
        if runtime.deferred && !deferred.is_empty() {
            r["deferredOperations"] = json!(deferred);
        }
    }
    r
}

/// The phase after `name` in `state`, and whether to acknowledge it.
pub fn next_state(state: &str, phase: &Value) -> Result<&'static str> {
    let name = phase["phase"].as_str().unwrap_or("");
    Ok(match (state, name) {
        ("launch", "launch") => "ready",
        ("ready", "ready") if phase["plan"]["status"] == "no-work" => "result",
        ("ready", "ready") => "protect",
        ("protect", "protected-read-ready") => "drain",
        ("drain", "reader-drain") => "result",
        ("result", "result") => "done",
        _ => bail!("unexpected bounded helper phase {name:?} while {state}"),
    })
}

/// 1 helper run under `lease`; `on_phase` sees every phase line as it
/// arrives (the daemon opens and drains readers there). The helper is
/// stopped at `deadline` (SIGTERM, then SIGKILL 1 s later), which leaves its
/// receipt for a later `recover`.
pub fn run(
    store_dir: &Path,
    runtime: &Runtime,
    lease: &StoreLease,
    expected_version: u64,
    action: &str,
    deferred: &[String],
    deadline: Duration,
    mut on_phase: impl FnMut(&str, &Value) -> Result<()>,
) -> Result<Value> {
    ensure!(expected_version >= 1, "invalid bounded cleanup before-version");
    // Released when the run ends, after the helper has exited.
    let mut reservation = crate::cli::admin::budget::hold(512.0, "bounded-cleanup")?;
    let mut cmd = Command::new(&runtime.executable);
    cmd.env_clear()
        .envs(base_env())
        .envs([
            ("RAYON_NUM_THREADS", "1"),
            ("TOKIO_WORKER_THREADS", "1"),
            ("LANCE_CPU_THREADS", "1"),
            ("LANCE_IO_THREADS", "1"),
            ("LANCE_DEFAULT_IO_BUFFER_SIZE", "33554432"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::sys::process::hide_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let pid = child.id() as i32;
    let finished = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let watchdog = {
        let (finished, timed_out) = (finished.clone(), timed_out.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            while !finished.load(Ordering::SeqCst) {
                if start.elapsed() >= deadline {
                    timed_out.store(true, Ordering::SeqCst);
                    let _ = crate::sys::process::kill(pid, crate::sys::process::SIGTERM);
                    std::thread::sleep(Duration::from_secs(1));
                    if !finished.load(Ordering::SeqCst) {
                        let _ = crate::sys::process::kill(pid, crate::sys::process::SIGKILL);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })
    };
    let mut stderr = child.stderr.take().context("helper stderr")?;
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let mut stdin = child.stdin.take().context("helper stdin")?;
    let stdout = BufReader::new(child.stdout.take().context("helper stdout")?);
    let outcome = (|| -> Result<Value> {
        // `reservation.attach(child.pid)`: the helper takes the charge.
        if cfg!(target_os = "macos") && !cfg!(test) && reservation.0.attach(&crate::cli::admin::budget::Budget::daemon(), i64::from(pid), false).is_err() {
            let _ = crate::sys::process::kill(pid, crate::sys::process::SIGTERM);
            bail!("Bounded cleanup helper ownership/resource admission refused");
        }
        writeln!(stdin, "{}", request(store_dir, runtime, lease, expected_version, action, deferred))?;
        stdin.flush()?;
        let mut state = "launch";
        let mut bytes = 0usize;
        for line in stdout.lines() {
            let line = line?;
            bytes += line.len() + 1;
            ensure!(bytes <= MAX_OUTPUT_BYTES, "bounded helper output exceeded its cap");
            let phase: Value = serde_json::from_str(&line).context("bounded helper phase")?;
            let name = phase["phase"].as_str().unwrap_or("").to_string();
            if name == "error" {
                bail!("Native refusal: {}", phase["reason"].as_str().unwrap_or("unknown"));
            }
            on_phase(&name, &phase)?;
            state = next_state(state, &phase)?;
            if state == "done" {
                return Ok(phase);
            }
            writeln!(stdin, "{}", lease.owner.nonce)?;
            stdin.flush()?;
        }
        bail!("bounded helper ended while {state}")
    })();
    drop(stdin);
    let status = child.wait()?;
    finished.store(true, Ordering::SeqCst);
    let _ = watchdog.join();
    let stderr = stderr_reader.join().unwrap_or_default();
    let tail = stderr.trim().lines().last().unwrap_or("").to_string();
    if timed_out.load(Ordering::SeqCst) {
        bail!("Bounded cleanup timed out after {} ms; completion is uncertain ({tail})", deadline.as_millis());
    }
    let result = outcome.map_err(|e| anyhow::anyhow!("{e:#}; bounded cleanup completion is uncertain ({tail})"))?;
    ensure!(status.success(), "bounded helper exited {status} after its result ({tail})");
    Ok(result)
}

/// `gmaxd maint --bounded` and `--bounded-recover`: 1 run under the
/// exclusive store lease, printing each phase with its time.
pub fn main(store_dir: &Path, helper_dir: &Path, action: &str, deadline: Duration) -> Result<Value> {
    let runtime = verify_runtime(helper_dir)?;
    let mut lease = StoreLease::acquire_exclusive(crate::lease::Options::new(store_dir).timeout_ms(1000).role("bounded-maintenance"))?;
    let outcome = (|| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let version = rt.block_on(async {
            let ds = super::cleanup::open(&store_dir.join("chunks.lance"), None).await?;
            Ok::<_, anyhow::Error>(ds.latest_version_id().await?)
        })?;
        let started = Instant::now();
        let mut phases = vec![];
        let result = run(store_dir, &runtime, &lease, version, action, &[], deadline, |name, phase| {
            let ms = started.elapsed().as_millis() as u64;
            eprintln!("[bounded] {ms} ms {name} {}", phase.get("plan").map(|p| p.to_string()).unwrap_or_default());
            phases.push(json!({"phase": name, "ms": ms}));
            Ok(())
        })?;
        Ok(json!({"outcome": "completed", "expectedVersion": version, "elapsedMs": started.elapsed().as_millis() as u64, "phases": phases, "result": result}))
    })();
    lease.release()?;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phases_follow_node_s_order() {
        let p = |name: &str| json!({"phase": name});
        assert_eq!(next_state("launch", &p("launch")).unwrap(), "ready");
        assert_eq!(next_state("ready", &json!({"phase": "ready", "plan": {"status": "no-work"}})).unwrap(), "result");
        assert_eq!(next_state("ready", &json!({"phase": "ready", "plan": {"status": "qualified"}})).unwrap(), "protect");
        assert_eq!(next_state("protect", &p("protected-read-ready")).unwrap(), "drain");
        assert_eq!(next_state("drain", &p("reader-drain")).unwrap(), "result");
        assert_eq!(next_state("result", &p("result")).unwrap(), "done");
        assert!(next_state("launch", &p("result")).is_err());
    }
}
