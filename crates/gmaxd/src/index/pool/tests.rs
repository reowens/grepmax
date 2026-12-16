//! The gate and the sets without models: each set is a number.

use super::*;
use std::sync::atomic::AtomicBool;
use std::thread;

fn limits(gate: f64, max_workers: usize, wait_ms: u64) -> Limits {
    Limits { window: 4, max_workers, gate, threads: 2, scale_up_wait: Duration::from_millis(wait_ms) }
}

fn pool(gate: f64, max_workers: usize, wait_ms: u64) -> Arc<Pool<usize>> {
    let made = Arc::new(AtomicUsize::new(1));
    Arc::new(Pool::new(
        Arc::new(0),
        limits(gate, max_workers, wait_ms),
        Box::new(move || Ok(made.fetch_add(1, Ordering::SeqCst))),
    ))
}

const NEVER: &dyn Fn() -> bool = &|| false;

#[test]
fn the_gate_admits_at_most_its_limit_and_makes_a_set_for_each() {
    let p = pool(3.0, 4, 0);
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..9)
        .map(|_| {
            let (p, running, most) = (p.clone(), running.clone(), most.clone());
            thread::spawn(move || {
                let _set = p.acquire(NEVER).unwrap().unwrap();
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(30));
                running.fetch_sub(1, Ordering::SeqCst);
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(most.load(Ordering::SeqCst), 3);
    assert_eq!(p.peak(), 3);
    // 3 files at once need 3 sets, never the 4th worker.
    assert_eq!(p.sets(), 3);
}

#[test]
fn a_fractional_gate_admits_as_node_compares_it() {
    // `fileOwners.size < 1.5`: 1 file, then a second.
    let p = pool(1.5, 4, 0);
    let a = p.acquire(NEVER).unwrap().unwrap();
    let b = p.acquire(NEVER).unwrap().unwrap();
    assert_eq!(p.peak(), 2);
    drop((a, b));
}

#[test]
fn another_set_waits_for_the_scale_up_delay() {
    let p = pool(3.0, 4, 300);
    let first = p.acquire(NEVER).unwrap().unwrap();
    assert_eq!(*first, 0);
    let started = Instant::now();
    let second = p.acquire(NEVER).unwrap().unwrap();
    let waited = started.elapsed();
    assert_eq!(*second, 1);
    assert!(waited >= Duration::from_millis(250), "{waited:?}");
    drop(first);
    // A free set is taken at once, the oldest first.
    let started = Instant::now();
    let third = p.acquire(NEVER).unwrap().unwrap();
    assert_eq!(*third, 0);
    assert!(started.elapsed() < Duration::from_millis(200));
    drop((second, third));
}

#[test]
fn a_backlog_over_4_files_per_set_makes_a_set_at_once() {
    let p = pool(8.0, 2, 60_000);
    let held = p.acquire(NEVER).unwrap().unwrap();
    let started = Instant::now();
    let waiters: Vec<_> = (0..5)
        .map(|_| {
            let p = p.clone();
            thread::spawn(move || {
                let set = p.acquire(NEVER).unwrap().unwrap();
                thread::sleep(Duration::from_millis(20));
                drop(set);
            })
        })
        .collect();
    for w in waiters {
        w.join().unwrap();
    }
    // 5 waiting on 1 set: the second set came without the 60 s wait.
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(p.sets(), 2);
    drop(held);
}

#[test]
fn ready_files_behind_the_live_dispatch_window_trigger_scale_up() {
    let p = pool(2.0, 4, 60_000);
    let first = p.acquire(NEVER).unwrap().unwrap();
    let now = Instant::now();
    assert_eq!(p.scale_up_delay(&p.lock(), now, 0), Duration::from_secs(60));
    assert_eq!(p.scale_up_delay(&p.lock(), now, 10), Duration::ZERO);

    let second = p.acquire_with_backlog(&|| now.elapsed() >= Duration::from_secs(2), 10).unwrap().unwrap();
    assert_eq!((*first, *second, p.peak(), p.sets()), (0, 1, 2, 2));
}

#[test]
fn files_are_admitted_in_the_order_they_came() {
    let p = pool(1.0, 1, 0);
    let held = p.acquire(NEVER).unwrap().unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut handles = Vec::new();
    for i in 0..4 {
        let (q, order) = (p.clone(), order.clone());
        handles.push(thread::spawn(move || {
            let _set = q.acquire(NEVER).unwrap().unwrap();
            order.lock().unwrap().push(i);
        }));
        // Each waiter queues before the next starts.
        while crate::embed::lock(&p.state).queue.len() < i + 1 {
            thread::sleep(Duration::from_millis(2));
        }
    }
    drop(held);
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(*order.lock().unwrap(), vec![0, 1, 2, 3]);
}

#[test]
fn a_stopped_waiter_leaves_the_queue() {
    let p = pool(1.0, 1, 0);
    let held = p.acquire(NEVER).unwrap().unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (p, flag) = (p.clone(), flag.clone());
        thread::spawn(move || p.acquire(&|| flag.load(Ordering::SeqCst)).unwrap().is_none())
    };
    thread::sleep(Duration::from_millis(50));
    flag.store(true, Ordering::SeqCst);
    assert!(waiter.join().unwrap());
    assert!(crate::embed::lock(&p.state).queue.is_empty());
    drop(held);
    // The place it left is free for the next.
    assert!(p.acquire(NEVER).unwrap().is_some());
}

#[test]
fn a_set_that_fails_to_load_frees_its_place() {
    let p: Pool<usize> = Pool::new(Arc::new(0), limits(2.0, 2, 0), Box::new(|| Err(anyhow::anyhow!("no models"))));
    let held = p.acquire(NEVER).unwrap().unwrap();
    assert_eq!(p.acquire(NEVER).err().map(|e| e.to_string()).as_deref(), Some("no models"));
    assert_eq!(crate::embed::lock(&p.state).files, 1);
    drop(held);
    assert_eq!(crate::embed::lock(&p.state).files, 0);
}

#[test]
fn sets_idle_over_60_s_are_dropped_but_the_first() {
    let p = pool(3.0, 4, 0);
    let a = p.acquire(NEVER).unwrap().unwrap();
    let b = p.acquire(NEVER).unwrap().unwrap();
    let c = p.acquire(NEVER).unwrap().unwrap();
    drop((a, b));
    assert_eq!(p.reap(Instant::now()), 0);
    // c is busy; a (the first) is kept.
    assert_eq!(p.reap(Instant::now() + Duration::from_secs(61)), 1);
    assert_eq!(p.sets(), 2);
    drop(c);
    assert_eq!(p.reap(Instant::now() + Duration::from_secs(61)), 1);
    assert_eq!(p.sets(), 1);
}

#[test]
fn the_scale_up_wait_reads_the_env_as_parse_int() {
    assert_eq!(scale_up_wait(None), Duration::from_secs(2));
    assert_eq!(scale_up_wait(Some("0")), Duration::ZERO);
    assert_eq!(scale_up_wait(Some(" 150ms")), Duration::from_millis(150));
    assert_eq!(scale_up_wait(Some("-1")), Duration::from_secs(2));
    assert_eq!(scale_up_wait(Some("x")), Duration::from_secs(2));
}

#[test]
fn each_set_after_the_first_holds_a_reservation_and_a_refusal_denies_the_pool() {
    use crate::cli::admin::budget::Reservation;
    let root = std::env::temp_dir().join(format!("gmaxd-pool-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let (reserved, refused) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (r, n, no) = (root.clone(), reserved.clone(), refused.clone());
    let p = Pool::new(Arc::new(0usize), limits(2.0, 2, 0), Box::new(|| Ok(1))).reserving(Box::new(move || {
        anyhow::ensure!(!no.load(Ordering::SeqCst), "Worker spawn denied: refused");
        let i = n.fetch_add(1, Ordering::SeqCst);
        std::fs::write(r.join(format!("w{i}.json")), "{}")?;
        Ok(Held(Reservation::held(&r, &format!("w{i}"))))
    }));
    let first = p.acquire(NEVER).unwrap().unwrap();
    let second = p.acquire(NEVER).unwrap().unwrap();
    assert_eq!((*first, *second, reserved.load(Ordering::SeqCst)), (0, 1, 1));
    assert!(root.join("w0.json").exists());
    drop((first, second));
    assert_eq!(p.reap(Instant::now() + Duration::from_secs(61)), 1);
    assert!(!root.join("w0.json").exists());
    refused.store(true, Ordering::SeqCst);
    let first = p.acquire(NEVER).unwrap().unwrap();
    assert!(p.acquire(NEVER).err().unwrap().to_string().contains("Worker spawn denied"));
    assert_eq!((p.sets(), reserved.load(Ordering::SeqCst)), (1, 1));
    drop(first);
    // `denySpawn`: the pool refuses every later file, a free set or not.
    refused.store(false, Ordering::SeqCst);
    assert_eq!(p.acquire(NEVER).err().unwrap().to_string(), "Worker spawn denied: refused");
    assert_eq!((p.sets(), reserved.load(Ordering::SeqCst)), (1, 1));
    let _ = std::fs::remove_dir_all(&root);
}
