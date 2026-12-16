//! Compiled only for the disposable project guest. The driver accepts
//! fixed actions after readiness, never a path, query or document.
use super::super::{present, read, write_new};
use super::append::Recovery;
use super::{DatabasePermit, Env, Project, Store, WriteTable, table};
use crate::chunk::{chunker::PreparedRow, sha256_hex};
use crate::embed::VECTOR_DIM;
use crate::write::rows::{Record, prepare_records};
use anyhow::{Result, ensure};
use arrow_array::Int32Array;
use lancedb::table::AddDataBuilder;
use std::convert::identity;
use std::fs::File;
use std::future::{pending, ready};
use std::time::Duration;

const LINES: [&str; 2] = ["Plant the apple trees in rows.", "Store pear seeds in a dry jar."];

fn vector(axis: usize) -> Vec<f32> {
    let mut values = vec![0.0; VECTOR_DIM];
    values[axis] = 1.0;
    values
}

fn chunks(path: &str) -> Vec<Record> {
    let rows = LINES.iter().enumerate().map(|(i, line)| PreparedRow {
        content: line.to_string(),
        start_line: i as i64 + 1,
        end_line: i as i64 + 1,
        chunk_index: i as i64,
        is_anchor: false,
        chunk_type: "text".into(),
        complexity: None,
        is_exported: false,
        defined_symbols: vec![],
        referenced_symbols: vec![],
        type_referenced_symbols: vec![],
        member_referenced_symbols: vec![],
        role: "DOCUMENTATION".into(),
        parent_symbol: String::new(),
        imports: vec![],
        exports: vec![],
        file_skeleton: String::new(),
        doc_status: None,
    }).collect();
    let mut records = prepare_records(path, &sha256_hex(LINES.join("\n").as_bytes()), rows);
    for (i, r) in records.iter_mut().enumerate() {
        r.embedding.vector = vector(i);
    }
    records
}

// A successful lock must drop the suspended operation and exit normally.
// Killing a stuck worker fails the foreground command and the guest case.
async fn barrier(scratch: &File, name: &str) -> Result<()> {
    write_new(scratch, name, b"")?;
    pending().await
}

// Stop inside the embedded engine while consuming the batch or in the
// final callback before execute() returns. A final callback alone proves
// nothing about durability. The next worker must inspect the manifest.
fn interrupt(add: AddDataBuilder, finishing: bool) -> AddDataBuilder {
    add.write_parallelism(1).progress(move |progress| {
        if progress.output_rows() > 0 && progress.done() == finishing {
            // SAFETY: stop only this disposable worker. The guest waits
            // for the stopped state before asking the supervisor to lock.
            unsafe { libc::raise(libc::SIGSTOP); }
        }
    })
}

async fn commit_cases(
    project: &Project<'_>, state: Recovery, writer: &WriteTable, reader: &Store, request: &[u8],
) -> Result<()> {
    let path = format!("{}notes.txt", project.prefix);
    let batch = || chunks(&path);
    let changed = || {
        let mut rows = batch();
        rows[0].embedding.vector = vector(2);
        rows
    };
    match request {
        b"interrupt" => {
            ensure!(state == Recovery::Clean && reader.rows == 0);
            project.append(writer, 1, batch(), ready(Ok(())), |a| interrupt(a, false)).await?;
            anyhow::bail!("Expected interruption during input.");
        }
        b"retry" => {
            ensure!(state == Recovery::Retry(1) && reader.rows == 0);
            let denied = project.nearest(reader, vector(0), ready(Ok(()))).await.unwrap_err();
            ensure!(denied.to_string() == "Append recovery required.");
            let changed = project.append(writer, 1, changed(), ready(Ok(())), identity).await.unwrap_err();
            ensure!(changed.to_string() == "Different or unresolved append.");
            project.append(writer, 1, batch(), ready(Ok(())), |a| interrupt(a, true)).await?;
            anyhow::bail!("Expected interruption before acknowledgement.");
        }
        b"reconcile" | b"receipt" => {
            let recovered = request == b"reconcile";
            ensure!(state == if recovered { Recovery::Committed(1) } else { Recovery::Clean });
            ensure!(reader.rows == if recovered { 2 } else { 4 });
            let version = project.append(writer, 1, batch(), ready(Ok(())), identity).await?;
            ensure!(version + u64::from(!recovered) == reader.version);
            let denied = project.append(writer, 1, changed(), ready(Ok(())), identity).await.unwrap_err();
            ensure!(denied.to_string() == "Changed append request.");
            let other = chunks(&format!("{}second.txt", project.prefix));
            let second = project.append(writer, 2, other, ready(Ok(())), identity).await?;
            let fresh = Store::open_encrypted(project.permit).await?;
            ensure!(second == version + 1 && fresh.version == second && fresh.rows == 4);
            project.require_settled()?;
            project.check()?;
            write_new(&project.permit.workspace.scratch, "verified", b"")
        }
        _ => anyhow::bail!("Unknown recovery case."),
    }
}

pub(in super::super) async fn exercise(
    permit: &DatabasePermit<'_>, (meta, writer, reader): &(Env, WriteTable, Store),
) -> Result<()> {
    let boot = std::fs::read_to_string("/proc/cmdline")?;
    let commit = boot.split_whitespace().any(|s| s == "gmax_focus=commit");
    if !commit && !boot.split_whitespace().any(|s| s == "gmax_focus=project") { return Ok(()) }
    ensure!(boot.split_whitespace().any(|s| s == "gmax_disposable=1"));
    let scratch = &permit.workspace.scratch;
    while !present(scratch, "request")? {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let request = read(scratch, "request")?;
    if commit {
        let (project, state) = Project::bind(permit, meta, reader, request == b"interrupt").await?;
        return commit_cases(&project, state, writer, reader, &request).await;
    }
    let create = request == b"write";
    ensure!(matches!(request.as_slice(), b"write" | b"cancel-write" | b"cancel-read" | b"verify"));
    ensure!(reader.rows == if create { 0 } else { 2 });
    let (project, state) = Project::bind(permit, meta, reader, create).await?;
    ensure!(state == Recovery::Clean);
    let path = format!("{}notes.txt", project.prefix);
    let fresh;
    let snapshot = if create {
        let foreign = chunks("/synthetic/orchard-copy/notes.txt");
        let error = project.append(writer, 1, foreign, ready(Ok(())), identity).await.unwrap_err();
        ensure!(error.to_string() == "Foreign project.");
        project.append(writer, 1, chunks(&path), ready(Ok(())), identity).await?;
        fresh = Store::open_encrypted(permit).await?;
        ensure!(fresh.version > reader.version && fresh.rows == 2);
        &fresh
    } else {
        reader
    };
    if request == b"cancel-write" {
        project.append(writer, 2, chunks(&path), barrier(scratch, "batch-ready"), identity).await?;
        anyhow::bail!("Cancelled append returned.");
    }
    if request == b"cancel-read" {
        project.nearest(snapshot, vector(1), barrier(scratch, "hits-ready")).await?;
        anyhow::bail!("Cancelled search returned.");
    }
    for (axis, expected) in LINES.iter().enumerate() {
        let hits = project.nearest(snapshot, vector(axis), ready(Ok(()))).await?;
        ensure!(hits.len() == 1 && hits[0].num_rows() == 1);
        let hit = &hits[0];
        ensure!(table::str_at(hit["path"].as_ref(), 0).as_deref() == Some(path.as_str()));
        ensure!(table::str_at(hit["content"].as_ref(), 0).as_deref() == Some(*expected));
        let lines = hit["start_line"].as_any().downcast_ref::<Int32Array>().unwrap();
        ensure!(lines.value(0) == axis as i32 + 1);
    }
    project.check()?;
    write_new(scratch, "verified", b"")
}
