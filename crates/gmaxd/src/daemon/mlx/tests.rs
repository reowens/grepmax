//! `tests/mlx-server-manager.test.ts`, case for case, on a fake host.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;

struct FakeChild {
    pid: i32,
    event: Mutex<Option<Option<String>>>,
}

impl Child for FakeChild {
    fn pid(&self) -> i32 {
        self.pid
    }
    fn event(&self) -> Option<Option<String>> {
        self.event.lock().unwrap().clone()
    }
}

fn child(pid: i32) -> Arc<FakeChild> {
    Arc::new(FakeChild { pid, event: Mutex::new(None) })
}

type Hook = Box<dyn FnOnce(&Fake) + Send>;

#[derive(Default)]
struct Fake {
    probes: Mutex<VecDeque<Health>>,
    default_probe: Mutex<Option<Health>>,
    probe_calls: AtomicUsize,
    deny_on_probe: Mutex<Option<String>>,
    port_pid: Mutex<Option<i32>>,
    spawns: Mutex<VecDeque<Result<Arc<FakeChild>, String>>>,
    spawn_calls: AtomicUsize,
    open_logs: AtomicUsize,
    terminated: Mutex<Vec<i32>>,
    on_terminate: Mutex<Option<Hook>>,
    sleeps: AtomicUsize,
    on_sleep: Mutex<Option<Hook>>,
    sleep_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    denied: Mutex<Option<String>>,
    admission_calls: AtomicUsize,
    /// When set, `reserve` hands out a record in this folder.
    ledger: Mutex<Option<PathBuf>>,
    attach_refusal: Mutex<Option<BudgetRefusal>>,
    stuck: AtomicBool,
}

struct D(Arc<Fake>);

fn unavailable() -> Health {
    Health::Unavailable("down".into())
}

fn healthy(model: &str, owner: Option<&str>) -> Health {
    Health::Healthy { model: model.into(), owner: owner.map(str::to_string) }
}

fn owned_ready() -> Health {
    healthy("model-a", Some("owner-token"))
}

impl Deps for D {
    fn shutting_down(&self) -> bool {
        false
    }
    fn probe_health(&self, _port: Option<u16>) -> BoxFuture<'_, Health> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            let f = &self.0;
            f.probe_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(reason) = f.deny_on_probe.lock().unwrap().take() {
                *f.denied.lock().unwrap() = Some(reason);
            }
            let next = f.probes.lock().unwrap().pop_front();
            next.or_else(|| f.default_probe.lock().unwrap().clone()).unwrap_or_else(unavailable)
        })
    }
    fn port_pid(&self, _port: Option<u16>) -> Option<i32> {
        *self.0.port_pid.lock().unwrap()
    }
    fn server_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from("/fake/mlx-embed-server"))
    }
    fn open_log(&self) -> std::io::Result<Option<std::fs::File>> {
        self.0.open_logs.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    fn spawn(&self, _dir: &Path, env: &[(String, String)], _log: Option<&std::fs::File>) -> Result<Arc<dyn Child>, String> {
        self.0.spawn_calls.fetch_add(1, Ordering::SeqCst);
        assert!(env.iter().any(|(k, v)| k == "GMAX_EMBED_OWNER_TOKEN" && v == "owner-token"));
        let next = self.0.spawns.lock().unwrap().pop_front().expect("an unexpected spawn");
        next.map(|c| c as Arc<dyn Child>)
    }
    fn terminate_group(&self, child: Arc<dyn Child>) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            self.0.terminated.lock().unwrap().push(child.pid());
            let hook = self.0.on_terminate.lock().unwrap().take();
            if let Some(hook) = hook {
                hook(&self.0);
            }
            !self.0.stuck.load(Ordering::SeqCst)
        })
    }
    fn sleep(&self, _ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.0.sleeps.fetch_add(1, Ordering::SeqCst);
            let hook = self.0.on_sleep.lock().unwrap().take();
            if let Some(hook) = hook {
                hook(&self.0);
            }
            let gate = self.0.sleep_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                gate.notified().await;
            }
        })
    }
    fn owner_token(&self) -> String {
        "owner-token".into()
    }
    fn assert_expansion_admission(&self) -> Result<(), String> {
        self.0.admission_calls.fetch_add(1, Ordering::SeqCst);
        self.0.denied.lock().unwrap().clone().map_or(Ok(()), Err)
    }
    fn budget_check(&self, _pid: Option<i32>) -> Result<(), String> {
        Ok(())
    }
    fn budget_reserve(&self, _mb: f64) -> Result<Reservation, BudgetRefusal> {
        let ledger = self.0.ledger.lock().unwrap().clone();
        Ok(ledger.map_or_else(Reservation::none, |root| {
            std::fs::write(root.join("r.json"), "{}").unwrap();
            Reservation::held(&root, "r")
        }))
    }
    fn budget_attach(&self, _reservation: &mut Reservation, _pid: i32) -> Result<(), BudgetRefusal> {
        self.0.attach_refusal.lock().unwrap().take().map_or(Ok(()), Err)
    }
    fn hf_home(&self, _model: &str) -> String {
        "/fake/hf".into()
    }
    fn now_ms(&self) -> u64 {
        1
    }
}

fn harness() -> (MlxServerManager, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    (MlxServerManager::new(Box::new(D(fake.clone()))), fake)
}

fn queue(f: &Fake, probes: impl IntoIterator<Item = Health>) {
    f.probes.lock().unwrap().extend(probes);
}

fn spawns(f: &Fake, children: impl IntoIterator<Item = Arc<FakeChild>>) {
    f.spawns.lock().unwrap().extend(children.into_iter().map(Ok));
}

fn terminated(f: &Fake) -> Vec<i32> {
    f.terminated.lock().unwrap().clone()
}

fn count(n: &AtomicUsize) -> usize {
    n.load(Ordering::SeqCst)
}

#[tokio::test]
async fn rejects_expansion_after_awaited_health_without_opening_logs_or_forking() {
    let (m, f) = harness();
    *f.deny_on_probe.lock().unwrap() = Some("quarantine enabled during health probe".into());
    let err = m.ensure(Some("model-a")).await.unwrap_err();
    assert!(err.contains("quarantine enabled"));
    assert_eq!(count(&f.admission_calls), 1);
    assert_eq!(count(&f.open_logs), 0);
    assert_eq!(count(&f.spawn_calls), 0);
    let s = m.status();
    assert_eq!(s["enabled"], false);
    assert_eq!(s["state"], "failed");
    assert!(s["error"].as_str().unwrap().contains("quarantine enabled"));
    // A heartbeat cannot turn a refusal into an automatic restart loop.
    m.check_health().await.unwrap();
    assert_eq!(count(&f.probe_calls), 1);
    assert_eq!(count(&f.admission_calls), 1);
}

#[tokio::test]
async fn rechecks_expansion_after_terminating_an_unhealthy_owned_server() {
    let (m, f) = harness();
    spawns(&f, [child(1234)]);
    queue(&f, [unavailable(), owned_ready()]);
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.spawn_calls), 1);

    queue(&f, [unavailable()]);
    *f.on_terminate.lock().unwrap() =
        Some(Box::new(|f: &Fake| *f.denied.lock().unwrap() = Some("pressure changed during termination".into())));
    let err = m.check_health().await.unwrap_err();
    assert!(err.contains("pressure changed during termination"));
    assert_eq!(terminated(&f), vec![1234]);
    assert_eq!(count(&f.admission_calls), 2);
    assert_eq!(count(&f.open_logs), 1);
    assert_eq!(count(&f.spawn_calls), 1);
    let s = m.status();
    assert_eq!((s["enabled"].clone(), s["state"].clone(), s["pid"].clone()), (json!(false), json!("failed"), Value::Null));
}

#[tokio::test]
async fn does_not_require_expansion_admission_to_adopt_an_existing_matching_server() {
    let (m, f) = harness();
    *f.default_probe.lock().unwrap() = Some(healthy("model-a", None));
    *f.denied.lock().unwrap() = Some("expansion denied".into());
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.admission_calls), 0);
    assert_eq!(count(&f.spawn_calls), 0);
    assert_eq!(m.status()["state"], "adopted-ready");
}

#[tokio::test]
async fn coalesces_concurrent_ensures_into_one_owned_spawn() {
    let (m, f) = harness();
    spawns(&f, [child(1234)]);
    queue(&f, [unavailable(), owned_ready()]);
    let (a, b) = tokio::join!(m.ensure(Some("model-a")), m.ensure(Some("model-a")));
    a.unwrap();
    b.unwrap();
    assert_eq!(count(&f.spawn_calls), 1);
    assert_eq!(count(&f.open_logs), 1);
    assert_eq!(count(&f.probe_calls), 2);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["model"].clone(), s["pid"].clone()), (json!("owned-ready"), json!("model-a"), json!(1234)));
}

#[tokio::test]
async fn adopts_a_matching_external_server_and_never_kills_it() {
    let (m, f) = harness();
    *f.default_probe.lock().unwrap() = Some(healthy("model-a", None));
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(m.status()["state"], "adopted-ready");
    m.stop().await;
    assert_eq!(count(&f.spawn_calls), 0);
    assert!(terminated(&f).is_empty());
}

#[tokio::test]
async fn leaves_a_healthy_wrong_model_server_untouched() {
    let (m, f) = harness();
    *f.default_probe.lock().unwrap() = Some(healthy("model-b", None));
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.spawn_calls), 0);
    assert!(terminated(&f).is_empty());
    let s = m.status();
    assert_eq!(s["state"], "failed");
    assert!(s["error"].as_str().unwrap().contains("model-b"));
}

#[tokio::test]
async fn does_not_kill_an_unrecognized_process_occupying_the_port() {
    let (m, f) = harness();
    *f.port_pid.lock().unwrap() = Some(777);
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.spawn_calls), 0);
    assert!(terminated(&f).is_empty());
    let s = m.status();
    assert_eq!(s["state"], "failed");
    assert!(s["error"].as_str().unwrap().contains("unrecognized PID 777"));
}

#[tokio::test]
async fn closes_the_parent_log_descriptor_on_a_synchronous_spawn_failure() {
    let (m, f) = harness();
    f.spawns.lock().unwrap().push_back(Err("uv missing".into()));
    m.ensure(Some("model-a")).await.unwrap();
    // The parent's log is a file the spawn borrows, dropped on every path.
    assert_eq!(count(&f.open_logs), 1);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["error"].clone()), (json!("failed"), json!("uv missing")));
}

#[tokio::test]
async fn reaps_a_child_that_reports_an_asynchronous_startup_error() {
    let (m, f) = harness();
    let c = child(1234);
    spawns(&f, [c.clone()]);
    let reported = c.clone();
    *f.on_sleep.lock().unwrap() =
        Some(Box::new(move |_: &Fake| *reported.event.lock().unwrap() = Some(Some("spawn uv ENOENT".into()))));
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.open_logs), 1);
    assert_eq!(terminated(&f), vec![1234]);
    // The child is no longer watched: no owned server holds it.
    assert_eq!(Arc::strong_count(&c), 1);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["error"].clone(), s["pid"].clone()), (json!("failed"), json!("spawn uv ENOENT"), Value::Null));
}

#[tokio::test]
async fn fully_reaps_a_child_after_startup_timeout() {
    let (m, f) = harness();
    let c = child(1234);
    spawns(&f, [c.clone()]);
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(count(&f.sleeps), 30);
    assert_eq!(terminated(&f), vec![1234]);
    assert_eq!(count(&f.open_logs), 1);
    assert_eq!(Arc::strong_count(&c), 1);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["error"].clone()), (json!("failed"), json!("MLX startup timed out")));
}

#[tokio::test]
async fn adopts_a_matching_server_that_wins_the_startup_race() {
    let (m, f) = harness();
    spawns(&f, [child(1234)]);
    queue(&f, [unavailable(), healthy("model-a", None)]);
    m.ensure(Some("model-a")).await.unwrap();
    assert_eq!(terminated(&f), vec![1234]);
    assert_eq!(m.status()["state"], "adopted-ready");
    f.terminated.lock().unwrap().clear();
    m.stop().await;
    assert!(terminated(&f).is_empty());
}

#[tokio::test]
async fn coalesces_concurrent_stops_and_terminates_only_its_owned_group() {
    let (m, f) = harness();
    spawns(&f, [child(1234)]);
    queue(&f, [unavailable(), owned_ready()]);
    m.ensure(Some("model-a")).await.unwrap();
    f.terminated.lock().unwrap().clear();
    tokio::join!(m.stop(), m.stop());
    assert_eq!(terminated(&f), vec![1234]);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["enabled"].clone()), (json!("stopped"), json!(false)));
}

#[tokio::test]
async fn cancels_and_reaps_an_owned_startup_when_stop_races_ensure() {
    let (m, f) = harness();
    spawns(&f, [child(1234)]);
    let gate = Arc::new(tokio::sync::Notify::new());
    *f.sleep_gate.lock().unwrap() = Some(gate.clone());
    let stopped = AtomicBool::new(false);
    let racer = async {
        while count(&f.spawn_calls) == 0 {
            tokio::task::yield_now().await;
        }
        let stopping = m.stop();
        futures::pin_mut!(stopping);
        // The stop begins (and waits on the ensure) before the sleep ends.
        assert!(futures::poll!(stopping.as_mut()).is_pending());
        gate.notify_one();
        stopping.await;
        stopped.store(true, Ordering::SeqCst);
    };
    let (ensured, ()) = tokio::join!(m.ensure(Some("model-a")), racer);
    ensured.unwrap();
    assert!(stopped.load(Ordering::SeqCst));
    assert_eq!(terminated(&f), vec![1234]);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["enabled"].clone()), (json!("stopped"), json!(false)));
}

#[tokio::test]
async fn reaps_an_unhealthy_owned_group_before_respawning() {
    let (m, f) = harness();
    spawns(&f, [child(1234), child(5678)]);
    queue(&f, [unavailable(), owned_ready(), unavailable(), owned_ready()]);
    m.ensure(Some("model-a")).await.unwrap();
    f.terminated.lock().unwrap().clear();
    m.check_health().await.unwrap();
    assert_eq!(terminated(&f), vec![1234]);
    assert_eq!(count(&f.spawn_calls), 2);
    let s = m.status();
    assert_eq!((s["state"].clone(), s["pid"].clone()), (json!("owned-ready"), json!(5678)));
}

#[test]
fn status_reads_as_a_never_enabled_manager_before_any_ensure() {
    let (m, _) = harness();
    let s = m.status();
    let keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["enabled", "state", "port", "model", "pid"]);
    assert_eq!((s["enabled"].clone(), s["state"].clone(), s["model"].clone()), (json!(false), json!("stopped"), json!(DEFAULT_MLX_EMBED_MODEL)));
}

fn ledger(f: &Fake) -> PathBuf {
    let root = std::env::temp_dir().join(format!("gmaxd-mlx-ledger-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    *f.ledger.lock().unwrap() = Some(root.clone());
    root
}

#[tokio::test]
async fn a_refused_attach_stops_the_group_and_disables_only_on_an_admission_refusal() {
    for admission in [true, false] {
        let (m, f) = harness();
        let root = ledger(&f);
        spawns(&f, [child(1234)]);
        queue(&f, [unavailable()]);
        *f.attach_refusal.lock().unwrap() = Some(BudgetRefusal { message: "resource child identity unavailable".into(), admission });
        m.ensure(Some("model-a")).await.unwrap();
        assert_eq!(terminated(&f), vec![1234]);
        assert!(!root.join("r.json").exists());
        let s = m.status();
        assert_eq!(s["state"], json!("failed"));
        assert_eq!(s["enabled"], json!(!admission));
        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn a_stopped_owned_server_releases_its_reservation_only_once_its_group_is_gone() {
    for stuck in [false, true] {
        let (m, f) = harness();
        let root = ledger(&f);
        spawns(&f, [child(1234)]);
        queue(&f, [unavailable(), owned_ready()]);
        m.ensure(Some("model-a")).await.unwrap();
        assert!(root.join("r.json").exists());
        f.stuck.store(stuck, Ordering::SeqCst);
        m.stop().await;
        assert_eq!(root.join("r.json").exists(), stuck);
        let _ = std::fs::remove_dir_all(root);
    }
}
