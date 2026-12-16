use super::*;
use super::super::{ArrayRef, RecordBatch, RecordBatchIterator, StringArray, register, symlink};
use std::sync::Arc;

const WAIT: Duration = Duration::from_secs(2);

#[tokio::test]
async fn close_cancels_followup_work_and_waits_for_both_homes() -> Result<()> {
    let rig = Rig::new()?;
    let file = rig.source.path.join("report.txt");
    let sibling = rig.base.join("projects/synthetic-other/report.txt");
    let first = rig.admit(0, &file, None)?;
    let second = rig.admit(1, &sibling, None)?;
    let queued = second.generation;
    let mut writes = vec![];
    first.dispatch(|| writes.push("patch"))?;
    let owner = rig.begin().await?;
    assert!(rig.begin().await.is_err());
    assert!(rig.recover(owner.generation).is_err());
    assert!(rig.admit(0, &file, None).is_err());
    assert!(rig.admit(1, &sibling, None).is_err());
    let (checked, settled) = tokio::join!(
        biased;
        owner.drain(WAIT),
        async {
            assert!(first.dispatch(|| writes.push("insert")).is_err());
            first.complete()?;
            assert!(rig.activity.exclusive().is_err());
            assert!(second.dispatch(|| writes.push("stale reply")).is_err());
            second.complete()
        }
    );
    settled?;
    assert_eq!(writes, ["patch"]);
    let checked = checked?;
    assert!(rig.stores[0].exclusive().is_err() && rig.stores[1].exclusive().is_err());
    checked.exclude()?;
    checked.reopen()?;
    assert!(rig.admit(0, &file, None).is_err());
    let alias = rig.base.join("alias");
    symlink(&rig.source.path, &alias)?;
    assert!(rig.admit(1, &alias.join("missing/report.txt"), None).is_err());
    assert!(rig.admit(1, &sibling, Some(queued)).is_err());
    let fresh = rig.admit(1, &sibling, None)?;
    fresh.dispatch(|| writes.push("fresh sibling"))?;
    fresh.complete()?;
    assert_eq!(writes, ["patch", "fresh sibling"]);
    Ok(())
}

#[tokio::test]
async fn timeout_stays_closed_until_explicit_completion_and_recovery() -> Result<()> {
    let rig = Rig::new()?;
    let active = rig.admit(1, &rig.source.path, None)?;
    let owner = rig.begin().await?;
    let operation = owner.generation;
    assert!(owner.drain(Duration::ZERO).await.is_err());
    assert!(rig.admit(0, &rig.source.path, None).is_err());
    assert!(rig.recover(active.generation).is_err());
    active.complete()?;
    let rig = rig.restart()?;
    assert!(rig.begin().await.is_err());
    let checked = rig.recover(operation)?.drain(WAIT).await?;
    checked.exclude()?;
    checked.reopen()?;
    assert!(rig.recover(operation).is_err());
    Ok(())
}

#[tokio::test]
async fn dropped_participant_cannot_acknowledge_a_lost_commit() -> Result<()> {
    let rig = Rig::new()?;
    let active = rig.admit(0, &rig.source.path, None)?;
    let owner = rig.begin().await?;
    let operation = owner.generation;
    drop(active);
    // The kernel lock is available, but there is no completion record.
    drop(rig.activity.exclusive()?);
    assert!(owner.drain(WAIT).await.is_err());
    let rig = rig.restart()?;
    assert!(rig.recover(operation)?.drain(WAIT).await.is_err());
    assert!(rig.admit(1, &rig.source.path, None).is_err());
    assert!(!rig.source.path.join(".gmax-private").exists());
    Ok(())
}

#[tokio::test]
async fn final_scan_catches_a_commit_submitted_before_closing() -> Result<()> {
    let rig = Rig::new()?;
    let path = rig.source.path.join("missing/report.txt");
    let active = rig.admit(1, &path, None)?;
    let mut submitted = None;
    active.dispatch(|| submitted = Some(path.clone()))?;
    let owner = rig.begin().await?;
    let operation = owner.generation;
    let submitted = submitted.unwrap();
    let paths: ArrayRef = Arc::new(StringArray::from(vec![submitted.to_str().unwrap()]));
    let batch = RecordBatch::try_from_iter([("path", paths)])?;
    let batches = RecordBatchIterator::new(vec![Ok(batch.clone())], batch.schema());
    let dir = rig.homes[1].path.join("lancedb");
    fs::create_dir(&dir)?;
    let table = dir.join("chunks.lance");
    let ds = lance::Dataset::write(batches, table.to_str().unwrap(), None).await?;
    active.complete()?;
    assert!(owner.drain(WAIT).await.is_err());
    assert!(rig.recover(operation)?.drain(WAIT).await.is_err());
    assert_eq!(ds.latest_version_id().await?, ds.version_id());
    assert!(rig.admit(0, &path, None).is_err());
    assert!(!rig.source.path.join(".gmax-private").exists());
    Ok(())
}

#[tokio::test]
async fn interrupted_owner_reacquires_guards_and_preserves_partial_exclusions() -> Result<()> {
    for stop in ["closing", "checking", "host", "excluded"] {
        let rig = Rig::new()?;
        let owner = rig.begin().await?;
        let operation = owner.generation;
        if stop == "closing" {
            drop(owner);
        } else {
            let checked = owner.drain(WAIT).await?;
            if stop == "host" {
                rig.reservations.reserve(&rig.digest)?;
            } else if stop == "excluded" {
                checked.exclude()?;
            }
            drop(checked);
        }
        let rig = rig.restart()?;
        let host = rig.reservations.entry(&rig.digest);
        let original = metadata(&host)?.map(|m| m.ino());
        let sibling = rig.base.join("projects/other");
        assert!(rig.admit(1, &sibling, None).is_err());
        assert!(rig.begin().await.is_err());
        let checked = rig.recover(operation)?.drain(WAIT).await?;
        checked.exclude()?;
        if let Some(ino) = original {
            assert_eq!(fs::symlink_metadata(&host)?.ino(), ino);
        }
        assert!(rig.admit(0, &sibling, None).is_err());
        checked.reopen()?;
        let rig = rig.restart()?;
        rig.admit(0, &sibling, None)?.complete()?;
        assert!(rig.admit(1, &rig.source.path, None).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn incompatible_writer_or_new_registration_refuses_without_cleanup() -> Result<()> {
    let rig = Rig::new()?;
    let marker = rig.homes[1].path.join("LOCK");
    fs::write(&marker, "legacy")?;
    assert!(rig.begin().await.is_err());
    assert_eq!(fs::read_to_string(&marker)?, "legacy");
    fs::remove_file(&marker)?;
    rig.admit(1, &rig.source.path, None)?.complete()?;
    let owner = rig.begin().await?;
    let operation = owner.generation;
    fs::write(&marker, "foreign")?;
    assert!(owner.drain(WAIT).await.is_err());
    assert_eq!(fs::read_to_string(&marker)?, "foreign");
    fs::remove_file(&marker)?;
    let checked = rig.recover(operation)?.drain(WAIT).await?;
    checked.exclude()?;
    fs::write(&marker, "late writer")?;
    assert!(checked.reopen().is_err());
    assert_eq!(fs::read_to_string(&marker)?, "late writer");
    fs::remove_file(&marker)?;
    register(&rig.homes[0].path, &rig.source.path);
    assert!(rig.recover(operation)?.drain(WAIT).await.is_err());
    assert!(rig.homes[0].path.join("projects.json").exists());
    assert!(rig.admit(0, &rig.source.path, None).is_err());
    Ok(())
}

#[tokio::test]
async fn recovery_refuses_replaced_source_offline_home_or_replaced_lock() -> Result<()> {
    for target in ["source", "secondary", "lock"] {
        let rig = Rig::new()?;
        let owner = rig.begin().await?;
        let operation = owner.generation;
        drop(owner);
        let path = match target {
            "source" => &rig.source.path,
            "secondary" => &rig.homes[1].path,
            _ => &rig.activity.path,
        };
        fs::rename(path, rig.base.join("original"))?;
        if target == "source" {
            fs::create_dir(path)?;
        } else if target == "lock" {
            fs::write(path, "")?;
        }
        assert!(rig.recover(operation).is_err());
        assert!(rig.admit(0, &rig.source.path, None).is_err());
        assert!(!rig.source.path.join(".gmax-private").exists());
        assert!(rig.restart().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn missing_or_damaged_state_never_initializes_an_open_gate() -> Result<()> {
    let rig = Rig::new()?;
    let owner = rig.begin().await?;
    let operation = owner.generation;
    drop(owner);
    let state = rig.control.entry("state");
    fs::write(&state, b"{")?;
    assert!(rig.recover(operation).is_err());
    assert!(rig.admit(0, &rig.source.path, None).is_err());
    fs::remove_file(&state)?;
    assert!(rig.begin().await.is_err());
    assert!(rig.admit(1, &rig.source.path, None).is_err());
    assert!(!state.exists());
    assert!(rig.restart().is_err());
    Ok(())
}
