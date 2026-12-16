//! gmaxd: the Rust daemon's read path (R6-1). `serve` opens a store copy
//! read-only and answers `search` and `search-v2` on its own Unix socket with
//! the Node daemon's request and answer shape (one JSON line each way).
//! `gate` replays a query set over that socket and compares the top results
//! with a baseline from `src/eval-search-baseline.ts`.

// Every line `serve` prints goes through `stamp` (Node's timestamped output).
macro_rules! println {
    () => { $crate::stamp::out(format_args!("")) };
    ($($t:tt)*) => { $crate::stamp::out(format_args!($($t)*)) };
}
macro_rules! eprintln {
    () => { $crate::stamp::err(format_args!("")) };
    ($($t:tt)*) => { $crate::stamp::err(format_args!($($t)*)) };
}

mod answer;
mod assets;
mod chunk;
mod cli;
mod storage;
mod daemon;
mod embed;
mod encode;
mod gate;
mod js_json;
mod generation;
mod index;
mod lease;
mod maint;
mod markdown;
mod meta;
mod pagerank;
#[cfg(target_os = "linux")]
mod private_owner;
mod pdf;
mod paths;
mod rank;
mod search;
mod seed;
mod serve_watch;
mod stamp;
mod store;
mod sys;
mod verbs;
mod walk;
mod write;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use sys::ipc::{AsyncStream, Listener};

const USAGE: &str = "usage:
  gmaxd serve --store <dir with chunks.lance> --socket <path>
              --models <models dir> [--ort-lib <libonnxruntime.so>] [--bounded-helper <dir>]
              [--meta <meta.lmdb>] [--generation-mark <mark>] [--watch 1 --root <dir>]
              [--control 1] [--daemon-version <version>]
              (--control 1: own the home's daemon.lock, daemon.pid and draining marker as
              Node's daemon does; --daemon-version: the version ping answers, the CLI's)
              (the projects come from the registry in GMAX_HOME; --project-root is ignored)
  gmaxd gate --socket <path> --project-root <root> --queries <queries.json>
             --baseline-off <json> --baseline-on <json> --out <dir>
  gmaxd walk --root <dir>
  gmaxd lease --store <dir> --mode shared|exclusive [--timeout-ms <n>] [--hold-ms <n>] [--then upgrade|downgrade]
  gmaxd watch --root <dir>
  gmaxd index --root <dir> --store <dir> --models <models dir> [--ort-lib <libonnxruntime.so>] [--reset 1]
  gmaxd generation [--home <dir>] | --cases <jsonl>
  gmaxd registry --home <dir> --op <json>
  gmaxd doc-status-refresh --root <dir> --store <dir> --meta <meta.lmdb>
  gmaxd chunk --file <path> [--file <path>...]
  gmaxd embed --models <models dir> [--ort-lib <libonnxruntime.so>] (--texts <json array> | --file <path>...) [--queries <json array>]
  gmaxd maint --store <dir> --cleanup | --fts-refresh | --fts-check | --fts-status | --coverage
  gmaxd replay --store <dir> --states <jsonl> --models <models dir> [--ort-lib <libonnxruntime.so>] [--id-index 1]
  gmaxd meta dump|reencode|copy|apply|watch|reconcile ...";

struct Server {
    /// The store searches read; a watcher's commit replaces it, and each
    /// request reads 1 snapshot.
    store: Arc<daemon::store_slot::StoreSlot>,
    encoder: encode::Encoder,
    /// `PATHS.globalRoot`: the registry each request reads.
    home: PathBuf,
    /// `activeGeneration`, resolved once at start.
    generation: generation::Generation,
    projects: Arc<daemon::projects::Projects>,
    /// What `status` keeps: the resource snapshot and compaction receipt.
    service: Arc<daemon::commands::projects::service::Service>,
    started: Instant,
}

fn args_map(args: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].strip_prefix("--").ok_or_else(|| anyhow!("unexpected argument {}\n{USAGE}", args[i]))?;
        let v = args.get(i + 1).ok_or_else(|| anyhow!("--{k} needs a value"))?;
        out.push((k.to_string(), v.clone()));
        i += 2;
    }
    Ok(out)
}

fn one(args: &[(String, String)], key: &str) -> Result<String> {
    args.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{key} is required\n{USAGE}"))
}

fn main() -> Result<()> {
    // transformers.js sets this in every Node worker before ONNX Runtime
    // loads (`src/backends/onnx-node.js`); without it ONNX Runtime starts
    // its telemetry and writes a device id under ~/.cache/Microsoft.
    // SAFETY: no other thread exists yet.
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
    // Windows cannot set argv0, so a binary named `gmax` runs as `gmaxd`
    // when started with `GMAX_AS_GMAXD` (`sys::process::gmaxd`), which goes
    // no further than this process.
    let as_gmaxd = cfg!(windows) && std::env::var_os(sys::process::AS_GMAXD).is_some();
    if as_gmaxd {
        // SAFETY: no other thread exists yet.
        unsafe { std::env::remove_var(sys::process::AS_GMAXD) };
    }
    let argv0 = std::env::args().next().unwrap_or_default();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    let _admission = private_owner::enter(&argv, !as_gmaxd && sys::process::named_gmax(&argv0))?;
    assets::init()?;
    if argv.len() == 1 && argv[0] == "--installation-identity" && !sys::process::named_gmax(&argv0) {
        let payload = assets::current().context("expected a native installation")?;
        std::println!("{} {}", env!("CARGO_PKG_VERSION"), payload.inventory_sha256);
        return Ok(());
    }
    if !as_gmaxd && sys::process::named_gmax(&argv0) {
        std::process::exit(cli::main(argv));
    }
    let Some(sub) = argv.first() else { bail!("{USAGE}") };
    if sub == "gmax" {
        std::process::exit(cli::main(argv[1..].to_vec()));
    }
    if sub == "hook" {
        std::process::exit(cli::hooks::run(&argv[1..]));
    }
    if sub == "maint" {
        return maint::main(&argv[1..]);
    }
    if sub == "meta" {
        return meta::cli::run(&argv[1..]);
    }
    let mut args = args_map(&argv[1..])?;
    if assets::current().is_some() && matches!(sub.as_str(), "serve" | "index" | "embed" | "replay")
        && !args.iter().any(|(k, _)| k == "ort-lib")
    {
        args.push(("ort-lib".into(), cli::admin::index_local::onnx_runtime_library()));
    }
    for (name, path) in &args {
        if matches!(name.as_str(), "file" | "root" | "project-root" | "queries" | "states" | "baseline-on" | "baseline-off") {
            let absolute = paths::resolve(&paths::cwd_string(), path);
            let allowed = if matches!(name.as_str(), "root" | "project-root") {
                !walk::private::blocked(&absolute)
            } else {
                walk::private::ReadVisibility::default().allows(&absolute)
            };
            if !allowed {
                bail!(walk::private::READ_REFUSAL);
            }
        }
    }
    // `process.title = "gmax-daemon"`, on the main thread before the runtime's.
    if sub == "serve" {
        if let Ok(token) = std::env::var("GMAX_INSTALL_HANDOVER") {
            let _ = HANDOVER.set(token);
            // SAFETY: before runtime creation. Never propagate admission to descendants.
            unsafe { std::env::remove_var("GMAX_INSTALL_HANDOVER") };
        }
        sys::title::set("gmax-daemon");
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    match sub.as_str() {
        "serve" => rt.block_on(serve(&args)),
        "gate" => rt.block_on(gate::run(&args)),
        "walk" => walk::cli_walk(&args),
        "watch" => walk::watch::cli::cli_watch(&args),
        "index" => index::cli::run(&args),
        "generation" => generation::cli::run(&args),
        "registry" => generation::registry::cli::run(&args),
        "doc-status-refresh" => markdown::cli::run(&args),
        "chunk" => chunk::run(&args),
        "embed" => embed::run(&args),
        "lease" => lease::cli::run(&args),
        "replay" => write::replay::run(&args),
        _ => bail!("{USAGE}"),
    }
}

impl Server {
    fn store(&self) -> Arc<store::Store> {
        self.store.get().expect("an active daemon opens its store before the socket listens")
    }
}

static HANDOVER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

// Check on both sides of taking the writer lock. A launch that raced the
// installer must not open the store after the old daemon has drained.
fn installation_gate(home: &Path) -> Result<()> {
    let path = home.join(".install-handover");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && HANDOVER.get().is_none() => return Ok(()),
        Ok(meta) if meta.is_file() && meta.len() <= 16384 => {
            if let (Some(token), Some(payload)) = (HANDOVER.get(), assets::current()) {
                let gate: Value = serde_json::from_slice(&std::fs::read(path)?)?;
                if gate["token"].as_str() == Some(token.as_str())
                    && gate["root"].as_str() == payload.root.to_str() && !token.is_empty()
                {
                    return Ok(());
                }
            }
        }
        _ => {}
    }
    bail!("installation handover in progress or superseded, use gmax-install status")
}

async fn serve(args: &[(String, String)]) -> Result<()> {
    installation_gate(&generation::default_home())?;
    let store_dir = one(args, "store")?;
    storage::lance(&store_dir)?;
    storage::ordinary(generation::default_home())?;
    storage::ordinary(generation::default_home().join("cache"))?;
    let socket = PathBuf::from(one(args, "socket")?);
    let opt = |key: &str| args.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let watch = args.iter().any(|(k, v)| k == "watch" && v != "0");
    let started = Instant::now();
    stamp::install();
    // `lastActivity` starts with the daemon.
    daemon::control::idle::touch();
    let home = generation::default_home();
    // `start({ readOnly })`: a critical reading refuses startup, and so
    // does a quarantine unless `--read-only`; a read-only start or a warning
    // starts the daemon paused.
    let read_only = args.iter().any(|(k, v)| k == "read-only" && v != "0");
    let start_paused = daemon::pressure::startup(read_only)?;
    let ort_lib = one(args, "ort-lib")?;
    if start_paused.is_none() {
        assets::check_ort(Path::new(&ort_lib))?;
    }
    let helper = daemon::maintenance::bounded::helper_dir(opt("bounded-helper"));
    // The watcher store, and `assertStandaloneWatchersStopped()` before any
    // resource opens.
    let watchers = Arc::new(daemon::watcher_store::WatcherStore::open(&home)?);
    if start_paused.is_none() {
        watchers.assert_standalone_watchers_stopped()?;
    }
    if let Some(v) = opt("daemon-version") {
        daemon::control::set_version(v);
    }
    // `--control 1`: the home's markers and lock before anything opens.
    let mut control = if args.iter().any(|(k, v)| k == "control" && v != "0") {
        match daemon::control::Control::acquire(daemon::control::Paths::new(&home, &socket))? {
            daemon::control::Start::Owned(c) => Some(c),
            daemon::control::Start::Locked => {
                eprintln!("[daemon] Another daemon is already running");
                std::process::exit(0);
            }
        }
    } else {
        None
    };
    installation_gate(&home)?;
    // The models run as the pool's workers run them, on the pool's threads.
    // A paused start, like Node's, opens no model.
    let onnx_threads = daemon::commands::projects::host::pool_onnx_threads(&home);
    let models = one(args, "models")?;
    let embedder = Arc::new(match start_paused {
        Some(_) => embed::Embedder::deferred(Path::new(&models), Path::new(&ort_lib), onnx_threads),
        None => embed::Embedder::with_threads(Path::new(&models), Path::new(&ort_lib), onnx_threads)?,
    });
    eprintln!("[gmaxd] onnx intra-op threads {onnx_threads}");
    // The pool's other session sets, made as files wait for them.
    index::pool::install(embedder.clone(), Path::new(&one(args, "models")?), index::pool::Limits::for_home(&home));
    let slot = Arc::new(daemon::store_slot::StoreSlot::new(&store_dir));
    let on_commit: daemon::projects::CommitHook = {
        let (slot, handle) = (slot.clone(), tokio::runtime::Handle::current());
        Arc::new(move || slot.after_commit(&handle))
    };
    let projects = Arc::new(daemon::projects::Projects::new(
        daemon::projects::ProjectsConfig {
            home: home.clone(),
            store_dir: walk::node_path::resolve(&store_dir),
            meta_path: opt("meta"),
            generation_mark: opt("generation-mark"),
            embedder: embedder.clone(),
            leases_file: Some(home.join("watch-leases.json")),
            watchers: Some(watchers.clone()),
        },
        on_commit,
    ));
    daemon::migration::install(daemon::migration::for_daemon(projects.clone()));
    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::channel::<()>(1);
    #[cfg(unix)]
    listen_for_stop_signals(stop_tx.clone())?;
    #[cfg(not(unix))]
    walk::watch::cli::install_stop_handler();
    // The daemon owns the store (`markIndexOwner`), and its maintenance loop
    // starts by checking the path and id indexes; a paused start does
    // neither.
    if start_paused.is_none() {
        write::index_check::own(&store_dir, || daemon::commands::indexing::ops::paused_reason().is_none());
        write::index_check::start(&store_dir).await;
    }
    // `serve --watch --root`: that root is watched for the daemon's life,
    // registered or not, before the store opens, since its watcher creates
    // the table in a store that has none.
    let watch_root = if watch {
        let root = paths::resolve(&std::env::current_dir()?.to_string_lossy(), &one(args, "root")?);
        let p = projects.clone();
        let r = root.clone();
        tokio::task::spawn_blocking(move || p.watch_for_life(&r)).await??;
        Some(root)
    } else {
        None
    };
    // A paused start serves the table it finds and creates nothing; with
    // none, each read answers why.
    let opened = if start_paused.is_some() {
        match daemon::commands::projects::startup::prepare_paused(&home, &store_dir) {
            true => slot.open().await.map(Some).or_else(|e| {
                eprintln!("[gmaxd] paused reader could not open the store: {e:#}");
                Ok(None)
            }),
            false => Ok(None),
        }
    } else {
        match daemon::commands::projects::startup::prepare(&home, &store_dir).await {
            Ok(()) => {
                slot.reserve_native();
                slot.open().await.map(Some)
            }
            Err(e) => Err(e),
        }
    };
    match opened {
        Ok(Some(store)) => eprintln!(
            "[gmaxd] store version {} rows {} fts {} doc_status {} indices {:?}",
            store.version, store.rows, store.fts_available, store.has_doc_status, store.indices
        ),
        Ok(None) => eprintln!("[gmaxd] paused with no store table: {}", daemon::commands::projects::startup::no_table(&store_dir)),
        Err(e) => {
            let p = projects.clone();
            let _ = tokio::task::spawn_blocking(move || p.stop_all()).await;
            return Err(e);
        }
    }
    let encoder = encode::Encoder::on(embedder);
    index::pool::set_dense(&generation::config::read_global_config(&home));
    // Startup step 6: the model server is made, not started.
    daemon::commands::llm::init(home.clone());
    #[cfg(unix)]
    if socket.exists() {
        if AsyncStream::connect(&socket).await.is_ok() {
            bail!("socket {} is in use", socket.display());
        }
        std::fs::remove_file(&socket)?;
    }
    // A named pipe has no stale file: one still served is another daemon's.
    let listener = match Listener::bind(&socket) {
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::AddrInUse => bail!("socket {} is in use", socket.display()),
        bound => bound.with_context(|| format!("bind {}", socket.display()))?,
    };
    if let Some(c) = &control {
        c.listening()?;
    }
    eprintln!("[gmaxd] listening on {} after {} ms", socket.display(), started.elapsed().as_millis());
    // `recordMaintenanceContainment` as the maintenance loop starts.
    let service =
        Arc::new(daemon::commands::projects::service::Service::new(&home, Path::new(&store_dir), start_paused.is_some()));
    let server = Arc::new(Server {
        store: slot,
        encoder,
        home,
        generation: generation::embedder_generation(),
        projects: projects.clone(),
        service,
        started,
    });
    {
        // `pauseWork` from a pressure check runs the `pause` command's transition.
        let weak = Arc::downgrade(&server);
        daemon::pressure::on_pause(Box::new(move |reason| {
            if let Some(server) = weak.upgrade() {
                daemon::commands::projects::service::pause(&server, &json!({"reason": reason}).as_object().cloned().unwrap_or_default());
            }
        }));
        if let Some(reason) = &start_paused {
            daemon::commands::projects::service::start_paused(&server, reason);
        }
    }
    // Startup step 6b: the MLX embed server, on Apple Silicon in gpu mode.
    daemon::mlx::start(&generation::config::read_global_config(&server.home), daemon::commands::indexing::ops::paused_reason().is_some())
        .await?;
    // Startup step 7: the daemon's own entry in the watcher store.
    watchers.register_daemon()?;
    // A bounded maintenance receipt left pending is recovered before any
    // watcher can move the head it checks.
    daemon::maintenance::bounded::install(helper);
    if start_paused.is_none() {
        daemon::maintenance::bounded::recover_before_writers(&walk::node_path::resolve(&store_dir)).await;
    }
    // Startup step 8, while the socket answers: the registered projects some
    // session still holds a lease on.
    let registered = daemon::pending::snapshot(&server.home);
    let step8 = {
        let p = projects.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = p.watch_leased() {
                eprintln!("[daemon] Failed to watch the leased projects: {e:#}");
            }
        })
    };
    // `startVersionCleanupLoop()` and `startBoundedCleanupLoop()` once the
    // resources are open (a paused start opens none, so its ticks pass).
    let maintenance = daemon::maintenance::start(daemon::commands::indexing::Ctx::of(&server));
    // Step 8b, after step 8: the projects left pending or in error.
    let step8 = daemon::pending::after_watching(daemon::commands::indexing::Ctx::of(&server), registered, step8);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
    let sweep_every = std::time::Duration::from_millis(daemon::projects::SWEEP_INTERVAL_MS);
    let mut sweep = tokio::time::interval_at(tokio::time::Instant::now() + sweep_every, sweep_every);
    let mut sweeping: Option<tokio::task::JoinHandle<()>> = None;
    let mut watched: Result<()> = Ok(());
    // Step 10 with `--control 1`: the idle check every heartbeat interval.
    let idle_timeout = control.as_ref().map(|_| daemon::control::idle::timeout_from_env());
    if idle_timeout.is_some_and(|t| t <= 0.0) {
        println!("{}", daemon::control::idle::DISABLED_LINE);
    }
    let idle_every = std::time::Duration::from_millis(daemon::control::idle::CHECK_INTERVAL_MS);
    let mut idle = tokio::time::interval_at(tokio::time::Instant::now() + idle_every, idle_every);
    let mut compromised = false;
    let mut by_signal = false;
    loop {
        tokio::select! {
            _ = stop_rx.recv() => {
                by_signal = walk::watch::cli::SIGNALLED.load(std::sync::atomic::Ordering::SeqCst);
                break;
            }
            _ = tick.tick() => {
                if walk::watch::cli::SIGNALLED.load(std::sync::atomic::Ordering::SeqCst) {
                    by_signal = true;
                    break;
                }
                if control.as_ref().is_some_and(|c| c.compromised()) {
                    compromised = true;
                    break;
                }
                let mut ended = false;
                for (root, outcome) in projects.reap() {
                    if watch_root.as_deref() == Some(root.as_str()) {
                        watched = outcome;
                        ended = true;
                    }
                }
                if ended || watch_root.as_deref().is_some_and(|r| !projects.is_watched(r)) {
                    break;
                }
            }
            _ = sweep.tick() => {
                // `heartbeat(process.pid)`: every entry of this daemon.
                let w = watchers.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = w.heartbeat() {
                        eprintln!("[daemon] watcher store heartbeat failed: {e:#}");
                    }
                });
                if let Some(c) = &control {
                    c.rotate_logs();
                }
                // HEARTBEAT_INTERVAL_MS: unwatch the projects no live lease wants.
                if sweeping.as_ref().is_none_or(|t| t.is_finished()) {
                    let p = projects.clone();
                    sweeping = Some(tokio::task::spawn_blocking(move || { p.sweep(); }));
                }
                // Then the heartbeat's pressure and resource checks, and
                // every 5th tick the MLX sidecar's health check.
                if daemon::pressure::heartbeat() {
                    daemon::mlx::heartbeat();
                }
            }
            _ = idle.tick(), if idle_timeout.is_some_and(|t| t > 0.0) => {
                let maintenance = write::index_check::running(&store_dir)
                    || daemon::commands::indexing::optimize::running()
                    || daemon::maintenance::bounded::running();
                let paused = daemon::commands::indexing::ops::paused_reason().is_some();
                let timeout = idle_timeout.unwrap_or_default();
                if let Some(line) = daemon::control::idle::check(timeout, lease::now_ms(), paused, maintenance) {
                    println!("{line}");
                    break;
                }
            }
            accepted = listener.accept() => {
                let (conn, _) = accepted?;
                let server = server.clone();
                let stop = stop_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_conn(server, conn, stop).await {
                        eprintln!("[gmaxd] connection error: {e:#}");
                    }
                });
            }
        }
    }
    drop(listener);
    let mut stage = stamp::Stages::start("stop admission");
    daemon::pressure::begin_shutdown();
    println!("[daemon] Shutting down...");
    daemon::commands::indexing::ops::close();
    projects.begin_shutdown();
    maintenance.abort();
    // `performShutdown` reads `hasUnfinishedRebuild()` first, which creates
    // a missing `projects.json`.
    let _ = generation::project::rebuild_pending(&server.home);
    stage.mark("control release");
    if let Some(c) = &mut control {
        c.begin_shutdown();
    }
    #[cfg(unix)]
    if control.is_none() {
        let _ = std::fs::remove_file(&socket);
    }
    let owns = control.as_ref().is_none_or(|c| c.owns());
    stage.mark("operation drain");
    daemon::pending::shutdown().await;
    let _ = step8.await;
    daemon::pending::shutdown().await;
    if let Some(t) = sweeping {
        let _ = t.await;
    }
    stage.mark("maintenance drain");
    let _ = maintenance.await;
    daemon::maintenance::drain(std::time::Duration::from_secs(30)).await;
    stage.mark("LLM server stop");
    daemon::commands::llm::shutdown().await;
    stage.mark("watcher quiesce");
    let stopped = tokio::task::spawn_blocking(move || projects.stop_all()).await?;
    // The MLX server stops only after file embedding has drained.
    stage.mark("MLX server stop");
    daemon::mlx::stop().await;
    stage.mark("watcher store cleanup");
    daemon::migration::close();
    // Each root left the watcher store as its watcher stopped; then the daemon's own entry.
    if owns {
        watchers.unregister_daemon();
    }
    // `VectorDB.close()` waits up to 10 s for a running index check.
    stage.mark("store close");
    let closing = store_dir.clone();
    tokio::task::spawn_blocking(move || write::index_check::close(&closing, std::time::Duration::from_secs(10))).await?;
    eprintln!("[gmaxd] {}", process_usage());
    stage.mark("control finish");
    if let Some(c) = &control {
        c.finish();
    }
    stage.finish();
    println!("[daemon] Shutdown complete");
    // `this.shutdown().finally(() => process.exit(0))`.
    if compromised {
        std::process::exit(0);
    }
    let result = watched.and(stopped);
    // `gracefulExit(0, { bySignal })`: a clean stop on SIGTERM or SIGINT ends
    // by that signal, which a service manager counts as clean.
    if by_signal && result.is_ok() {
        walk::watch::cli::exit_by_signal();
    }
    result
}

#[cfg(unix)]
fn listen_for_stop_signals(stop: tokio::sync::mpsc::Sender<()>) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::spawn(async move {
        let sig = tokio::select! {
            _ = terminate.recv() => libc::SIGTERM,
            _ = interrupt.recv() => libc::SIGINT,
        };
        walk::watch::cli::record_stop_signal(sig);
        let _ = stop.try_send(());
    });
    Ok(())
}

/// Peak resident memory and CPU time of this process, from /proc.
fn process_usage() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status.lines().find(|l| l.starts_with(name)).map(|l| l[name.len()..].trim().to_string()).unwrap_or_default()
    };
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 100.0;
    format!("usage peak_rss={} rss={} user_cpu_s={:.2} sys_cpu_s={:.2}", field("VmHWM:"), field("VmRSS:"), ticks(11), ticks(12))
}

async fn handle_conn(server: Arc<Server>, conn: AsyncStream, stop: tokio::sync::mpsc::Sender<()>) -> Result<()> {
    let (read, mut write) = conn.into_split();
    let mut reader = BufReader::new(tokio::io::AsyncReadExt::take(read, 1_000_000));
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 || !line.ends_with('\n') {
        return Ok(());
    }
    let (reply, shutdown) = match serde_json::from_str::<Value>(line.trim_end_matches('\n')) {
        Ok(Value::Object(cmd)) => {
            let shutdown = cmd.get("cmd").and_then(|v| v.as_str()) == Some("shutdown");
            if shutdown {
                daemon::pressure::begin_shutdown();
            }
            (daemon::dispatch(&server, &cmd).await, shutdown)
        }
        Ok(_) => (daemon::Reply::Line(json!({"ok": false, "error": "unknown command: undefined"})), false),
        Err(_) => (daemon::Reply::Line(json!({"ok": false, "error": "invalid JSON"})), false),
    };
    match reply {
        daemon::Reply::Line(resp) => {
            let mut out = serde_json::to_string(&resp)?;
            out.push('\n');
            write.write_all(out.as_bytes()).await?;
        }
        daemon::Reply::Stream(mut rx) => {
            // startHeartbeat: a heartbeat line every 5 s keeps the client's
            // watchdog from firing while no progress arrives.
            let mut beat = tokio::time::interval(std::time::Duration::from_secs(5));
            beat.tick().await;
            loop {
                let line = tokio::select! {
                    next = rx.recv() => match next {
                        Some(v) => v,
                        None => break,
                    },
                    _ = beat.tick() => json!({"type": "heartbeat", "ts": walk::watch::recovery::now_ms()}),
                };
                let mut out = serde_json::to_string(&line)?;
                out.push('\n');
                if write.write_all(out.as_bytes()).await.is_err() {
                    // The client went away: dropping the receiver tells the
                    // handler, as Node's abort on close does.
                    return Ok(());
                }
            }
        }
    }
    write.shutdown().await?;
    if shutdown {
        let _ = stop.send(()).await;
    }
    Ok(())
}

/// `String(value || "")`.
fn js_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
        Some(Value::Bool(true)) => "true".into(),
        _ => String::new(),
    }
}

/// `resolveContainedPath(root, input)` as the search case calls it.
fn resolve_contained(root: &str, input: &str) -> Result<String> {
    Ok(paths::contained(root, input)?)
}

fn valid_max_per_file(v: Option<&Value>) -> Result<Option<usize>, ()> {
    match v {
        None => Ok(None),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f >= 1.0 && f <= 9_007_199_254_740_991.0 => Ok(Some(f as usize)),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

/// The `search` / `search-v2` case of `handleCommand` and `handleDaemonSearch`.
async fn handle_search(server: &Server, cmd: &Map<String, Value>, is_v2: bool) -> Result<Value> {
    let err = |e: &str| Ok(json!({"ok": false, "error": e}));
    let project_root = js_string(cmd.get("projectRoot"));
    if project_root.is_empty() {
        return err("missing projectRoot");
    }
    let query = js_string(cmd.get("query"));
    if query.is_empty() {
        return err("missing query");
    }
    let limit = match cmd.get("limit") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => 10.0,
    };
    let Ok(max_per_file) = valid_max_per_file(cmd.get("maxPerFile")) else {
        return err("invalid maxPerFile");
    };
    if !(limit.fract() == 0.0 && (1.0..=1000.0).contains(&limit)) {
        return err("invalid limit");
    }
    let filters = cmd.get("filters").filter(|f| f.is_object());
    let project_roots = filters.and_then(|f| f.get("projectRoots"));
    let entries = generation::registry::load_registry(&server.home)?;
    let readable = daemon::eligibility::readable(&entries);
    let eligible = |r: &str| readable.contains(&r);
    if is_v2 {
        let Some(list) = project_roots.and_then(|v| v.as_array()).filter(|l| !l.is_empty()) else {
            return err("missing projectRoots");
        };
        if list.iter().any(|r| r.as_str().is_none_or(|s| !eligible(s))) {
            return err("invalid projectRoots");
        }
        if filters.is_some_and(|f| f.get("inPrefixes").is_some() || f.get("excludePrefixes").is_some()) {
            return err("project path filters are not valid for cross-project search");
        }
    } else if project_roots.is_some() {
        return err("projectRoots requires search-v2");
    } else {
        if let Some(legacy) = filters.and_then(|f| f.get("project_roots")).and_then(|v| v.as_str()) {
            if legacy.split(',').any(|r| !eligible(r)) {
                return err("invalid project_roots");
            }
        }
        for key in ["inPrefixes", "excludePrefixes"] {
            if let Some(list) = filters.and_then(|f| f.get(key)).and_then(|v| v.as_array()) {
                for p in list.iter().filter_map(|v| v.as_str()) {
                    resolve_contained(&project_root, p)?;
                }
            }
        }
    }
    let path_prefix = match cmd.get("pathPrefix") {
        Some(Value::String(p)) => {
            if is_v2 {
                return err("pathPrefix is not valid for cross-project search");
            }
            Some(format!("{}/", resolve_contained(&project_root, p)?.trim_end_matches('/')))
        }
        _ => None,
    };
    // `Daemon.search` while paused: the keyword-only search, with none of
    // the checks below.
    if let Some(reason) = daemon::commands::indexing::ops::paused_reason() {
        let request = daemon::paused::search::Request {
            project_root: &project_root,
            query: &query,
            limit: limit as usize,
            max_per_file,
            filters,
            path_prefix: path_prefix.as_deref(),
            include_graph: cmd.get("includeGraph") == Some(&Value::Bool(true)),
            include_skeletons: cmd.get("includeSkeletons") == Some(&Value::Bool(true)),
        };
        daemon::control::idle::touch();
        return Ok(daemon::paused::search::search(server, request, &reason).await);
    }
    // handleDaemonSearch: the stale refusal over every root searched, then
    // "not watched", each from the registry read again.
    let entries = generation::registry::load_registry(&server.home)?;
    let candidates: Vec<&str> = match project_roots.and_then(|v| v.as_array()) {
        Some(list) if is_v2 => list.iter().filter_map(|v| v.as_str()).collect(),
        _ => vec![project_root.as_str()],
    };
    if daemon::eligibility::stale_embedding(&entries, &candidates, &server.generation)? {
        return Ok(json!({"ok": false, "error": "stale_embedding", "hint": daemon::eligibility::STALE_EMBEDDING_HINT}));
    }
    let status = daemon::eligibility::status(&entries, &project_root);
    if daemon::eligibility::not_watched(server.projects.is_watched(&project_root), status) {
        return Ok(json!({"ok": false, "error": "project not watched", "hint": format!("run: gmax add {project_root}")}));
    }
    daemon::control::idle::touch();
    let diagnostics = cmd.get("diagnostics") == Some(&Value::Bool(true));
    let seeds = match seed::build_seed_context(cmd.get("seeds").filter(|s| s.is_object())) {
        Ok(s) => s,
        Err(e) => return Ok(json!({"ok": false, "error": "search_failed", "hint": e})),
    };
    let opts = search::SearchOptions {
        rerank: cmd.get("rerank") == Some(&Value::Bool(true)),
        explain: cmd.get("explain") == Some(&Value::Bool(true)),
        diagnostics,
        max_per_file,
        history: cmd.get("history") == Some(&Value::Bool(true)),
        project_root: Some(project_root.clone()),
        seeds,
        debug_stages: cmd.get("debugStages") == Some(&Value::Bool(true)),
    };
    let store = server.store();
    let result = match search::search(
        &store,
        &server.encoder,
        &query,
        Some(limit as usize),
        &opts,
        filters,
        path_prefix.as_deref(),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => return Ok(json!({"ok": false, "error": "search_failed", "hint": format!("{e:#}")})),
    };
    let t = result.timings;
    eprintln!(
        "[gmaxd] search {}ms: encode {}ms, vector {}ms, fts {}ms, rerank {}ms, {} results",
        t.total_ms,
        t.encode_ms,
        t.vector_ms,
        t.fts_ms,
        t.rerank_ms,
        result.data.len()
    );
    let skeleton_paths = (cmd.get("includeSkeletons") == Some(&Value::Bool(true)) && !result.data.is_empty())
        .then(|| answer::skeleton_paths(&result.data, cmd.get("skeletonLimit")));
    let mut resp = Map::new();
    resp.insert("ok".into(), json!(true));
    resp.insert("data".into(), Value::Array(result.data));
    if !result.warnings.is_empty() {
        resp.insert("warnings".into(), json!(result.warnings));
    }
    if diagnostics {
        if let Some(d) = result.diagnostics {
            resp.insert("diagnostics".into(), d);
        }
    }
    // Each root's `indexState`, read after the search as Node reads it; the
    // other roots of a cross-project search add a warning when not settled
    // (`response.warnings ??= []`, so a new list lands after `indexState`).
    let entries = generation::registry::load_registry(&server.home)?;
    let state = |r: &str| server.projects.index_state(r, daemon::eligibility::status(&entries, r));
    resp.insert("indexState".into(), state(&project_root));
    for root in candidates.iter().filter(|r| **r != project_root) {
        if let Some(health) = daemon::projects::index_state::footer(&state(root)) {
            let list = resp.entry("warnings").or_insert_with(|| json!([]));
            if let Value::Array(items) = list {
                items.push(json!(format!("{root}: {health}")));
            }
        }
    }
    let mut skeletons = None;
    if let Some(paths) = skeleton_paths {
        let mut found = Map::new();
        for p in paths {
            if let Some(sk) = verbs::rows::stored_skeleton(&store, &p).await {
                found.insert(p, Value::String(sk));
            }
        }
        skeletons = Some(found);
    }
    // A 1-hop graph around the raw query over the whole project; left out
    // when it cannot be built, as Node's best-effort graph is.
    let graph = if cmd.get("includeGraph") == Some(&Value::Bool(true)) {
        verbs::graph::builder::Builder::new(&store, Some(&project_root), &[])
            .build_graph_multi_hop(&query, 1, None)
            .await
            .ok()
    } else {
        None
    };
    answer::attach(&mut resp, skeletons, graph);
    if let Some(d) = result.debug_stages {
        resp.insert("debugStages".into(), d);
    }
    let resp = Value::Object(resp);
    let size = serde_json::to_string(&resp).map(|s| s.len()).unwrap_or(0);
    if size > 2 * 1024 * 1024 && !opts.debug_stages {
        return Ok(json!({"ok": false, "error": "oversize", "hint": format!("{size} bytes — falling back to in-process search")}));
    }
    Ok(resp)
}
