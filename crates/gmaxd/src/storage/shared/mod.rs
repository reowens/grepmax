//! Only the supervised native process can hold encrypted database handles.
mod access;
mod database;
mod layout;
mod supervisor;
mod worker;
pub(crate) use database::DatabasePermit;

use super::kernel::{self, Key, Policy};
use anyhow::{Context, Result, bail, ensure};
use layout::{Phase, Record, Store, nonce};
use std::fs::TryLockError;
use std::path::Path;
use std::time::{Duration, Instant};
use supervisor::{Supervisor, Terminal};

pub fn run(action: &str, parent: &Path, id: Option<&str>, database: bool) -> i32 {
    match execute(action, parent, id, database) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("gmax storage: {e}");
            1
        }
    }
}

fn execute(action: &str, parent: &Path, id: Option<&str>, database: bool) -> Result<()> {
    // SAFETY: identity getters have no arguments. Do not provision as root
    // or use a privileged helper to bypass filesystem permissions.
    ensure!(unsafe { libc::getuid() != 0 && libc::getuid() == libc::geteuid() },
        "Run storage management as the unprivileged owner.");
    if action == "provision" {
        let terminal = Terminal::open().context("A trusted fscrypt executable and foreground terminal are required.")?;
        let id = nonce();
        println!("Shared store ID {id}. Keep this ID and the parent location for recovery.");
        let store = Store::open(parent, &id, true)?;
        supervisor::supervise(&store, terminal, true, false)?;
        return report_closed(&store);
    }

    let store = Store::open(parent, id.context("Missing store ID.")?, false)
        .context("Store unavailable or backing identity changed. Use the original device and parent.")?;
    let mut exclusive = try_lock(&store)?;
    let mut r = store.load().context("Missing, damaged or mismatched recovery record. Access refused.")?;
    if action == "status" {
        let state = observe(&store, &r, exclusive)?;
        println!("{} {state}", store.id);
        ensure!(state != "provisioning_incomplete", "Key absent. Keep this reservation and provision a fresh store.");
        ensure!(matches!(state, "locked" | "unlocked" | "locked_unverified"), "Recovery or closure is pending.");
        return Ok(());
    }
    if !exclusive && action == "lock" {
        let generation = r.generation.as_deref().context("Busy. No active generation to lock.")?;
        store.request_lock(generation)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if try_lock(&store)? { exclusive = true; break }
            std::thread::sleep(Duration::from_millis(100));
        }
        ensure!(exclusive, "Closure not confirmed. Check storage status.");
        store.clear_request(generation);
        r = store.load()?;
    }
    ensure!(exclusive, "Store busy. Lock the running session first.");
    match action {
        "unlock" => {
            ensure!(matches!(observe(&store, &r, true)?, "locked" | "locked_unverified") && r.initialized,
                "Fresh unlock requires verified key absence. Run storage recover.");
            let terminal = Terminal::open().context("A trusted fscrypt executable and foreground terminal are required.")?;
            supervisor::supervise(&store, terminal, false, database)?;
        }
        "recover" => close(&store, &mut r)?,
        "lock" => ensure!(r.phase == Phase::Locked, "Interrupted session. Run storage recover."),
        _ => bail!("Unsupported storage action."),
    }
    report_closed(&store)
}

fn try_lock(store: &Store) -> Result<bool> {
    match store.wrapper.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn actual_policy(store: &Store) -> Result<Policy> {
    kernel::policy(&store.home()?)?.context("No installed policy. Provisioning incomplete, recovery pending.")
}

fn recorded_policy(store: &Store, r: &Record) -> Result<Policy> {
    let p = r.policy.context("Unknown policy. Recovery required.")?;
    ensure!(p == actual_policy(store)?, "Changed encryption policy. Refusing access.");
    Ok(p)
}

fn observe(store: &Store, r: &Record, exclusive: bool) -> Result<&'static str> {
    if r.policy.is_none() { return Ok("recovery_required") }
    let p = recorded_policy(store, r)?;
    let state = kernel::key(&store.wrapper, &p)?;
    Ok(classify(r.phase, r.verified, state, exclusive))
}

// Status never reads encrypted contents or holds a file across key removal.
fn classify(phase: Phase, verified: bool, state: Key, exclusive: bool) -> &'static str {
    match (phase, state, exclusive) {
        (Phase::Locked, Key::Absent, _) if verified => "locked",
        (Phase::Locked, Key::Absent, _) => "locked_unverified",
        (Phase::Active, Key::Owned, false) if verified => "unlocked",
        (Phase::Incomplete, Key::Absent, _) => "provisioning_incomplete",
        (Phase::Failed, _, _) => "lock_failed",
        (Phase::Closing, _, false) => "closing",
        (Phase::Opening | Phase::Provisioning, _, false) => "opening",
        _ => "recovery_required",
    }
}

fn report_closed(store: &Store) -> Result<()> {
    let r = store.load()?;
    let state = observe(store, &r, true)?;
    ensure!(matches!(state, "locked" | "locked_unverified"), "Closure unverified. Run storage recover.");
    println!("{} {state}", store.id);
    Ok(())
}

// After a crash between policy installation and journal replacement, only
// bind a v2 key on the originally reserved inode with our own claim.
fn bind_created(store: &Store, r: &mut Record) -> Result<()> {
    ensure!(r.phase == Phase::Provisioning && r.generation.is_some() && !r.initialized && r.policy.is_none());
    let p = actual_policy(store)?;
    ensure!(p[0] == 2 && kernel::key(&store.wrapper, &p)? == Key::Owned,
        "Cannot establish ownership of the new policy. Recovery remains pending.");
    r.policy = Some(p);
    Ok(())
}

fn close(store: &Store, r: &mut Record) -> Result<()> {
    // Under the exclusive wrapper lock, only this supervisor should be
    // advancing the record. Preserve a replacement for explicit recovery.
    let current = store.load().is_ok_and(|saved| &saved == &*r);
    if r.policy.is_none() {
        ensure!(current, "Provisioning record changed. Recovery required. A key may still be present.");
        bind_created(store, r).context("Cannot prove the new key's identity. Recovery remains pending. A key may still be present.")?;
    }
    let p = recorded_policy(store, r).context("Cannot confirm the original policy. Recovery required.")?;
    if !current {
        // Only use the original, verified binding for emergency removal.
        // Never take a policy or generation from the replacement journal.
        kernel::close(&store.wrapper, &p)
            .context("Storage record changed. Recovery required. A key may still be present.")?;
        bail!("Storage record changed. Original key removed. Recovery required.");
    }
    let generation = r.generation.take();
    r.phase = Phase::Closing;
    // A failed journal write must not prevent removal. The durable opening
    // record already prevents reuse, and success still needs a durable close.
    let _ = store.save(r);
    // All handles under home have gone out of scope. Use the wrapper fd.
    if kernel::close(&store.wrapper, &p).is_err() {
        r.phase = Phase::Failed;
        let _ = store.save(r);
        bail!("Lock failed. Files may be open or another user may hold the key. Close handles and run storage recover.");
    }
    ensure!(recorded_policy(store, r)? == p && kernel::key(&store.wrapper, &p)? == Key::Absent,
        "Closure unverified. Run storage recover.");
    if let Some(g) = generation { store.clear_request(&g) }
    if !r.initialized {
        r.phase = Phase::Incomplete;
        store.save(r)?;
        bail!("Key absent but provisioning incomplete. Keep this reservation and provision a fresh store.");
    }
    r.phase = Phase::Locked;
    store.save(r).context("Key absent but recovery record could not be finalized.")
}

fn open(store: &Store, guard: &Supervisor<'_>, r: &mut Record, create: bool) -> Result<()> {
    let dir = store.home()?;
    if create {
        ensure!(r.phase == Phase::Provisioning && r.policy.is_none() && kernel::policy(&dir)?.is_none());
    } else {
        ensure!(r.phase == Phase::Locked && r.initialized);
        let policy = recorded_policy(store, r)?;
        ensure!(kernel::supported(&policy) && kernel::key(&store.wrapper, &policy)? == Key::Absent,
            "The key is not absent. Recovery required.");
        r.phase = Phase::Opening;
    }
    let generation = nonce();
    r.generation = Some(generation.clone());
    if let Err(error) = store.save(r) {
        // No helper ran. Do not remove a key on behalf of a session that
        // could not establish its opening record.
        if !create { r.phase = Phase::Locked; }
        return Err(error);
    }
    guard.tool(store, &dir, create, &generation)?;
    if create {
        ensure!(&store.load()? == &*r, "Provisioning record changed.");
        bind_created(store, r)?;
        store.save(r)?;
    }
    guard.verify(store, r)?;
    r.initialized = true;
    if !create { r.verified = true; }
    store.save(r)
}

fn session(store: &Store, guard: &mut Supervisor<'_>, create: bool, database: bool) -> Result<()> {
    let mut r = store.load()?;
    if create {
        let result = open(store, guard, &mut r, true);
        // Require a real lock and a second, independent passphrase entry.
        close(store, &mut r)?;
        result?;
    }
    let result = open(store, guard, &mut r, false).and_then(|()| {
        if !create {
            r.phase = Phase::Active;
            store.save(&r)?;
            guard.hold(store, &r, database)?;
        }
        Ok(())
    });
    // Do not adopt or remove a key found before we recorded an opening.
    if r.phase != Phase::Locked { close(store, &mut r)? }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_a_surviving_key_nor_a_stale_session_proves_access() {
        assert_eq!(classify(Phase::Active, true, Key::Owned, false), "unlocked");
        assert_eq!(classify(Phase::Active, true, Key::Owned, true), "recovery_required");
        assert_eq!(classify(Phase::Active, false, Key::Owned, false), "recovery_required");
        for key in [Key::Shared, Key::Other, Key::Incomplete, Key::Absent] {
            assert_eq!(classify(Phase::Active, true, key, false), "recovery_required");
        }
        for phase in [Phase::Provisioning, Phase::Opening, Phase::Active, Phase::Closing] {
            assert_eq!(classify(phase, true, Key::Absent, true), "recovery_required");
        }
    }

    #[test]
    fn lock_is_a_durable_decision_and_a_live_observation() {
        assert_eq!(classify(Phase::Locked, true, Key::Absent, true), "locked");
        assert_eq!(classify(Phase::Locked, false, Key::Absent, true), "locked_unverified");
        assert_eq!(classify(Phase::Failed, true, Key::Absent, true), "lock_failed");
        assert_eq!(classify(Phase::Incomplete, false, Key::Absent, true), "provisioning_incomplete");
        for key in [Key::Shared, Key::Other, Key::Incomplete, Key::Owned] {
            assert_eq!(classify(Phase::Locked, true, key, true), "recovery_required");
        }
    }
}
