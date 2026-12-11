//! `gmax doctor --torn-store` (`src/commands/doctor-torn-store.ts`) over the
//! checks of `lib/store/torn-store.ts`: find a tail commit a power loss left
//! empty, and with `--fix` roll the table back to its newest whole version
//! under the exclusive store lease, then mark the files to re-embed.
use crate::cli::home::global_root;
use crate::cli::out::{error, log};
use crate::lease::{Options, StoreLease, TimeoutError};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAGIC_MANIFEST: &[u8] = b"LANC";
const MAGIC_ARROW: &[u8] = b"ARROW1";
const MAX_SAFE: u128 = 9_007_199_254_740_991;

/// `TornFile`.
#[derive(Clone)]
struct TornFile {
    path: String,
    size: u64,
    reason: String,
}

/// `TornStoreAssessment`.
struct Assessment {
    status: &'static str,
    latest: Option<i64>,
    restore: Option<i64>,
    moves: Vec<TornFile>,
    refusals: Vec<TornFile>,
    summary: String,
}

/// `manifestVersion`: `<n>.manifest`, the inverted u64 names mapped back.
fn manifest_version(name: &str) -> Option<i64> {
    let digits = name.strip_suffix(".manifest")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i128 = digits.parse().ok()?;
    let version = if n > i64::MAX as i128 { u64::MAX as i128 - n } else { n };
    (version <= MAX_SAFE as i128).then_some(version as i64)
}

/// The manifest's protobuf `Reader`.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    end: usize,
}

type R<T> = Result<T, String>;

impl<'a> Reader<'a> {
    fn done(&self) -> bool {
        self.pos >= self.end
    }

    fn big(&mut self) -> R<u128> {
        let mut result: u128 = 0;
        let mut shift = 0;
        while shift < 70 {
            if self.pos >= self.end {
                return Err("truncated varint".into());
            }
            let byte = self.buf[self.pos];
            self.pos += 1;
            result |= ((byte & 0x7f) as u128) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err("varint too long".into())
    }

    fn varint(&mut self) -> R<u64> {
        let v = self.big()?;
        if v > MAX_SAFE {
            return Err("varint out of range".into());
        }
        Ok(v as u64)
    }

    fn sub(&mut self) -> R<Reader<'a>> {
        let len = self.varint()? as usize;
        if self.pos + len > self.end {
            return Err("truncated field".into());
        }
        let reader = Reader { buf: self.buf, pos: self.pos, end: self.pos + len };
        self.pos += len;
        Ok(reader)
    }

    fn string(&mut self) -> R<String> {
        let r = self.sub()?;
        Ok(String::from_utf8_lossy(&self.buf[r.pos..r.end]).into_owned())
    }

    fn skip(&mut self, wire: u64) -> R<()> {
        match wire {
            0 => {
                self.big()?;
            }
            1 => self.pos += 8,
            2 => {
                self.sub()?;
            }
            5 => self.pos += 4,
            _ => return Err(format!("unsupported wire type {wire}")),
        }
        if self.pos > self.end {
            return Err("truncated field".into());
        }
        Ok(())
    }

    /// `fields(fn)`: `f` returns whether it consumed the field.
    fn fields(&mut self, mut f: impl FnMut(&mut Self, u64, u64) -> R<bool>) -> R<()> {
        while !self.done() {
            let key = self.varint()?;
            let field = (key & 0xffff_ffff) >> 3;
            let wire = key & 7;
            if !f(self, field, wire)? {
                self.skip(wire)?;
            }
        }
        Ok(())
    }
}

/// `ManifestRefs`.
struct Refs {
    version: i64,
    data_files: Vec<(String, u64)>,
    deletion_files: Vec<String>,
}

/// `parseFragment`.
fn parse_fragment(mut reader: Reader, refs: &mut Refs) -> R<()> {
    let mut id = 0u64;
    let mut files = vec![];
    let mut deletion: Option<(u64, u64, u128)> = None;
    reader.fields(|r, field, wire| {
        if field == 1 && wire == 0 {
            id = r.varint()?;
        } else if field == 2 && wire == 2 {
            let mut file = r.sub()?;
            let (mut path, mut size, mut external) = (String::new(), 0u64, false);
            file.fields(|f, n, w| {
                if n == 1 && w == 2 {
                    path = f.string()?;
                } else if n == 6 && w == 0 {
                    size = f.varint()?;
                } else if n == 7 {
                    external = true;
                } else {
                    return Ok(false);
                }
                Ok(true)
            })?;
            if !path.is_empty() && !external {
                files.push((path, size));
            }
        } else if field == 3 && wire == 2 {
            let mut del = r.sub()?;
            let mut current = (0u64, 0u64, 0u128);
            let result = del.fields(|d, n, w| {
                if w != 0 {
                    return Ok(false);
                }
                match n {
                    1 => current.0 = d.varint()?,
                    2 => current.1 = d.varint()?,
                    3 => current.2 = d.big()?,
                    _ => return Ok(false),
                }
                Ok(true)
            });
            deletion = Some(current);
            result?;
        } else {
            return Ok(false);
        }
        Ok(true)
    })?;
    refs.data_files.extend(files);
    if let Some((kind, read_version, del_id)) = deletion {
        refs.deletion_files.push(format!("{id}-{read_version}-{del_id}.{}", if kind == 1 { "bin" } else { "arrow" }));
    }
    Ok(())
}

/// `parseManifest`.
fn parse_manifest(buf: &[u8]) -> R<Refs> {
    if buf.is_empty() {
        return Err("empty".into());
    }
    if buf.len() < 16 {
        return Err("smaller than 16 bytes".into());
    }
    if &buf[buf.len() - 4..] != MAGIC_MANIFEST {
        return Err("no manifest footer".into());
    }
    let pos = i64::from_le_bytes(buf[buf.len() - 16..buf.len() - 8].try_into().expect("8 bytes"));
    if pos < 0 || pos + 4 > buf.len() as i64 - 16 {
        return Err("manifest position out of range".into());
    }
    let pos = pos as usize;
    let length = u32::from_le_bytes(buf[pos..pos + 4].try_into().expect("4 bytes")) as i64;
    if length != buf.len() as i64 - pos as i64 - 20 {
        return Err("manifest length does not match".into());
    }
    let mut refs = Refs { version: -1, data_files: vec![], deletion_files: vec![] };
    let mut reader = Reader { buf, pos: pos + 4, end: pos + 4 + length as usize };
    reader.fields(|r, field, wire| {
        if field == 2 && wire == 2 {
            let sub = r.sub()?;
            parse_fragment(sub, &mut refs)?;
        } else if field == 3 && wire == 0 {
            refs.version = r.varint()? as i64;
        } else {
            return Ok(false);
        }
        Ok(true)
    })?;
    Ok(refs)
}

fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.modified().ok().and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

/// `listDir`: sorted names, none when unreadable.
fn list_dir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    names.sort();
    names
}

/// `hasTail`.
fn has_tail(file: &Path, size: u64, magic: &[u8]) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    if size < magic.len() as u64 {
        return false;
    }
    let mut buf = vec![0u8; magic.len()];
    let read = std::fs::File::open(file).and_then(|mut f| {
        f.seek(SeekFrom::Start(size - magic.len() as u64))?;
        f.read_exact(&mut buf)
    });
    read.is_ok() && buf == magic
}

/// `damageOf`.
fn damage_of(file: &Path, size: u64, magic: Option<&[u8]>) -> Option<String> {
    if size == 0 {
        return Some("empty".into());
    }
    match magic {
        Some(m) if !has_tail(file, size, m) => Some("no file footer".into()),
        _ => None,
    }
}

/// `assessTornStore(tableDir)`.
fn assess(table_dir: &Path) -> Assessment {
    let mut manifests: Vec<(String, i64)> =
        list_dir(&table_dir.join("_versions")).into_iter().filter_map(|n| manifest_version(&n).map(|v| (n, v))).collect();
    manifests.sort_by(|a, b| b.1.cmp(&a.1));
    let latest = manifests.first().map(|m| m.1);
    let mut a = Assessment { status: "healthy", latest, restore: None, moves: vec![], refusals: vec![], summary: String::new() };
    if manifests.is_empty() {
        a.summary = "no table versions".into();
        return a;
    }

    let mut restore: Option<(i64, f64, Refs)> = None;
    let mut newer = vec![];
    let mut newer_whole = vec![];
    for (name, version) in &manifests {
        let rel = format!("_versions/{name}");
        let file = table_dir.join(&rel);
        let Ok(stat) = std::fs::metadata(&file) else { continue };
        let parsed = std::fs::read(&file)
            .map_err(|e| e.to_string())
            .and_then(|buf| parse_manifest(&buf))
            .and_then(|refs| if refs.version != *version { Err(format!("records version {}", refs.version)) } else { Ok(refs) });
        let refs = match parsed {
            Ok(r) => r,
            Err(reason) => {
                newer.push(TornFile { path: rel, size: stat.len(), reason });
                continue;
            }
        };
        let mut broken = vec![];
        for (data, size) in &refs.data_files {
            match std::fs::metadata(table_dir.join("data").join(data)) {
                Err(_) => broken.push(format!("data/{data} missing")),
                Ok(s) if s.len() == 0 => broken.push(format!("data/{data} empty")),
                Ok(s) if *size > 0 && s.len() != *size => broken.push(format!("data/{data} is {} of {size} bytes", s.len())),
                Ok(_) => {}
            }
        }
        for del in &refs.deletion_files {
            match std::fs::metadata(table_dir.join("_deletions").join(del)) {
                Err(_) => broken.push(format!("_deletions/{del} missing")),
                Ok(s) if s.len() == 0 => broken.push(format!("_deletions/{del} empty")),
                Ok(_) => {}
            }
        }
        if broken.is_empty() {
            restore = Some((*version, mtime_ms(&stat), refs));
            break;
        }
        let more = if broken.len() > 3 { format!(" and {} more", broken.len() - 3) } else { String::new() };
        newer_whole.push(TornFile {
            path: rel,
            size: stat.len(),
            reason: format!("manifest loads but names damaged files: {}{more}", broken[..broken.len().min(3)].join(", ")),
        });
    }

    let Some((restore_version, restore_mtime, refs)) = restore else {
        a.status = "refused";
        a.refusals = newer_whole.into_iter().chain(newer).collect();
        a.summary = "no whole table version found; nothing moved".into();
        return a;
    };
    a.restore = Some(restore_version);
    if Some(restore_version) == latest {
        a.summary = format!("latest version {restore_version} is whole");
        return a;
    }
    a.moves.extend(newer);
    a.refusals.extend(newer_whole);

    let data_refs: HashSet<&str> = refs.data_files.iter().map(|d| d.0.as_str()).collect();
    let deletion_refs: HashSet<&str> = refs.deletion_files.iter().map(String::as_str).collect();
    let classify = |a: &mut Assessment, rel: String, is_newer: bool, magic: Option<&[u8]>| {
        let file = table_dir.join(&rel);
        let Ok(stat) = std::fs::metadata(&file) else { return };
        if !stat.is_file() {
            return;
        }
        let Some(reason) = damage_of(&file, stat.len(), magic) else { return };
        if is_newer {
            a.moves.push(TornFile { path: rel, size: stat.len(), reason });
        } else {
            a.refusals.push(TornFile { path: rel, size: stat.len(), reason: format!("{reason}, older than version {restore_version}") });
        }
    };
    let leading_number = |s: &str| s.parse::<f64>().unwrap_or(f64::NAN);
    for name in list_dir(&table_dir.join("_transactions")) {
        let Some(stem) = name.strip_suffix(".txn") else { continue };
        let Some((n, rest)) = stem.split_once('-') else { continue };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) || rest.is_empty() {
            continue;
        }
        classify(&mut a, format!("_transactions/{name}"), leading_number(n) >= restore_version as f64, None);
    }
    for name in list_dir(&table_dir.join("_deletions")) {
        let Some((stem, ext)) = name.rsplit_once('.') else { continue };
        let parts: Vec<&str> = stem.split('-').collect();
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !matches!(ext, "arrow" | "bin") || parts.len() != 3 || !parts.iter().all(|p| numeric(p)) || deletion_refs.contains(name.as_str()) {
            continue;
        }
        let magic = (ext == "arrow").then_some(MAGIC_ARROW);
        classify(&mut a, format!("_deletions/{name}"), leading_number(parts[1]) >= restore_version as f64, magic);
    }
    for name in list_dir(&table_dir.join("data")) {
        if !name.ends_with(".lance") || data_refs.contains(name.as_str()) {
            continue;
        }
        let Ok(stat) = std::fs::metadata(table_dir.join("data").join(&name)) else { continue };
        classify(&mut a, format!("data/{name}"), mtime_ms(&stat) > restore_mtime, Some(MAGIC_MANIFEST));
    }

    let latest_text = latest.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
    if !a.refusals.is_empty() {
        a.status = "refused";
        a.summary = format!(
            "version {latest_text} is damaged but {} damaged file(s) are not safe to move automatically; nothing moved",
            a.refusals.len()
        );
    } else {
        a.status = "repairable";
        a.summary = format!(
            "version {latest_text} is damaged; version {restore_version} is the newest whole version ({} damaged file(s) to move)",
            a.moves.len()
        );
    }
    a
}

/// `stamp(now)`: local `YYYYMMDD-HHMMSS`.
fn stamp() -> String {
    // SAFETY: localtime_r writes the broken-down local time into `tm`.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{}{:02}{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

fn fsync_path(p: &Path) {
    if let Ok(f) = std::fs::File::open(p) {
        let _ = f.sync_all();
    }
}

/// `repairTornStore(storeDir)`, run under the exclusive lease: moves the
/// damaged tail into `quarantine-torn-store-<stamp>` beside the store.
fn repair(store_dir: &Path) -> Result<(String, usize), String> {
    let table_dir = store_dir.join("chunks.lance");
    let found = assess(&table_dir);
    if found.status != "repairable" {
        return Ok((found.summary, 0));
    }
    if let Some(f) = found.moves.iter().find(|f| f.path.contains(".pre-") || f.path.contains("..")) {
        return Err(format!("refusing to move {}", f.path));
    }
    let parent = store_dir.parent().unwrap_or(Path::new("/"));
    let name = parent.join(format!("quarantine-torn-store-{}", stamp())).to_string_lossy().into_owned();
    let mut quarantine = name.clone();
    let mut n = 2;
    while Path::new(&quarantine).exists() {
        quarantine = format!("{name}-{n}");
        n += 1;
    }
    let target = Path::new(&quarantine).join("chunks.lance");
    let io = |e: std::io::Error| e.to_string();
    std::fs::create_dir_all(&target).map_err(io)?;
    let restore = found.restore.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
    let mut list = vec![format!("# {}", found.summary), format!("# table {}", table_dir.to_string_lossy()), format!("# restored version {restore}")];
    list.extend(found.moves.iter().map(|f| format!("{}\t{}\t{}", f.path, f.size, f.reason)));
    list.push(String::new());
    let list_file = Path::new(&quarantine).join("moved.txt");
    std::fs::write(&list_file, list.join("\n")).map_err(io)?;
    fsync_path(&list_file);

    let mut dirs: Vec<PathBuf> = vec![];
    for f in &found.moves {
        let from = table_dir.join(&f.path);
        let to = target.join(&f.path);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(io)?;
        }
        std::fs::rename(&from, &to).map_err(io)?;
        for d in [from.parent(), to.parent()].into_iter().flatten() {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_path_buf());
            }
        }
    }
    for d in &dirs {
        fsync_path(d);
    }
    let after = assess(&table_dir);
    let moved = found.moves.len();
    let latest = found.latest.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
    let summary = if after.status == "healthy" && after.latest == found.restore {
        format!("Rolled the store back from damaged version {latest} to whole version {restore}: moved {moved} empty or unreadable file(s) to {quarantine}")
    } else {
        format!("Moved {moved} damaged file(s) to {quarantine}, but the store is still not whole: {}", after.summary)
    };
    Ok((summary, moved))
}

/// `getPathHashes`: each path's row hashes, none without a table.
async fn path_hashes(store_dir: &str) -> anyhow::Result<HashMap<String, HashSet<String>>> {
    use futures::TryStreamExt;
    use lancedb::query::{ExecutableQuery, QueryBase, Select};
    let mut hashes: HashMap<String, HashSet<String>> = HashMap::new();
    let db = lancedb::connect(store_dir).execute().await?;
    let Ok(table) = db.open_table("chunks").execute().await else { return Ok(hashes) };
    let mut stream = table.query().select(Select::columns(&["path", "hash"])).execute().await?;
    while let Some(batch) = stream.try_next().await? {
        let (Some(paths), Some(row_hashes)) = (batch.column_by_name("path"), batch.column_by_name("hash")) else { continue };
        for i in 0..batch.num_rows() {
            let path = crate::write::table::str_at(paths.as_ref(), i).unwrap_or_else(|| "null".into());
            let hash = crate::write::table::str_at(row_hashes.as_ref(), i).unwrap_or_else(|| "null".into());
            hashes.entry(path).or_default().insert(hash);
        }
    }
    Ok(hashes)
}

/// `reconcileMetaWithTable`: the metadata entries claiming vectors the
/// table lacks (no rows, or rows of another revision); marked for reindex
/// unless `dry_run`. Takes a shared lease unless the caller holds one.
fn reconcile(store_dir: &Path, lmdb: &Path, dry_run: bool, leased: bool) -> Result<Vec<(String, &'static str)>, String> {
    let dir = store_dir.to_string_lossy().into_owned();
    // Node constructs the cache first; its throw comes before any lease.
    let meta = crate::meta::MetaCache::open(lmdb, dry_run).map_err(|e| e.to_string())?;
    let mut lease = if leased { None } else { Some(StoreLease::acquire_shared(Options::new(&dir).role("gmax")).map_err(|e| e.to_string())?) };
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let hashes = rt.block_on(path_hashes(&dir)).map_err(|e| e.to_string());
    if let Some(l) = lease.as_mut() {
        let _ = l.release();
    }
    let hashes = hashes?;
    let mut marked = vec![];
    meta.for_each_entry(|path, entry| {
        if entry.has_vectors() != Some(true) {
            return Ok(());
        }
        let present = hashes.get(path);
        if present.is_some_and(|set| entry.hash().is_some_and(|h| set.contains(h))) {
            return Ok(());
        }
        marked.push((path.to_string(), if present.is_some() { "rows from an older revision" } else { "no rows" }));
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    if !dry_run && !marked.is_empty() {
        let deletes: Vec<String> = marked.iter().map(|m| m.0.clone()).collect();
        meta.write(&[], &deletes).map_err(|e| e.to_string())?;
    }
    Ok(marked)
}

fn print_files(label: &str, files: &[TornFile], agent: bool) {
    for f in files {
        log(&if agent { format!("{label}\t{}\tbytes={}\treason={}", f.path, f.size, f.reason) } else { format!("  {label} {} ({} bytes): {}", f.path, f.size, f.reason) });
    }
}

/// `runTornStoreDoctor`.
pub fn run(fix: bool, agent: bool) -> i32 {
    let store_dir = global_root().join("lancedb");
    let lmdb = global_root().join("cache").join("meta.lmdb");
    let found = assess(&store_dir.join("chunks.lance"));
    let null = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
    log(&if agent {
        format!(
            "torn_store\tstatus={}\tlatest={}\trestore={}\tmoves={}\trefusals={}",
            found.status,
            null(found.latest),
            null(found.restore),
            found.moves.len(),
            found.refusals.len()
        )
    } else {
        format!("{}  Store: {}", if found.status == "healthy" { "ok  " } else { "FAIL" }, found.summary)
    });
    print_files("move", &found.moves, agent);
    print_files("refuse", &found.refusals, agent);

    if fix && found.status == "repairable" {
        if let Some(denied) = crate::meta::store_mutation_denied_reason() {
            error(&format!("gmax doctor --torn-store --fix refused: {denied}"));
            return 2;
        }
        let dir = store_dir.to_string_lossy().into_owned();
        let mut lease = match StoreLease::acquire_exclusive(Options::new(&dir).timeout_ms(1000).role("doctor:torn-store-repair")) {
            Ok(l) => l,
            Err(e) => {
                if let Some(t) = e.downcast_ref::<TimeoutError>() {
                    let held: Vec<String> = t.blockers.iter().map(|o| format!("{} pid={}", o.role, crate::cli::out::js_number(o.pid))).collect();
                    let by = if held.is_empty() { "an unverified owner".to_string() } else { held.join(", ") };
                    error(&format!("Repair refused: the store is held by {by}. The daemon repairs a torn store when it starts: gmax watch restart"));
                    return 2;
                }
                return uncaught(&e.to_string());
            }
        };
        let result = repair(&store_dir).and_then(|(summary, moved)| {
            log(&summary);
            if moved == 0 {
                return Ok(2);
            }
            let marked = reconcile(&store_dir, &lmdb, false, true)?;
            log(&format!("Marked {} file(s) for reindex; the next catch-up re-embeds them", marked.len()));
            Ok(0)
        });
        let _ = lease.release();
        return result.unwrap_or_else(|e| uncaught(&e));
    }

    if found.status != "healthy" {
        return 2;
    }
    let marked = match reconcile(&store_dir, &lmdb, !fix, false) {
        Ok(m) => m,
        Err(e) => {
            error(&format!("Metadata reconcile check failed: {e}"));
            return 2;
        }
    };
    log(&if agent {
        format!("meta_reconcile\tdry_run={}\tmarked={}", !fix, marked.len())
    } else {
        format!(
            "{}  Metadata: {} file(s) {} for reindex",
            if marked.is_empty() { "ok  " } else { "WARN" },
            marked.len(),
            if fix { "marked" } else { "would be marked" }
        )
    });
    let shown = if agent { marked.len() } else { marked.len().min(50) };
    for (path, reason) in &marked[..shown] {
        log(&if agent { format!("reindex\t{path}\t{reason}") } else { format!("  {path}: {reason}") });
    }
    if !agent && marked.len() > 50 {
        log(&format!("  and {} more", marked.len() - 50));
    }
    if marked.is_empty() || fix { 0 } else { 1 }
}

/// A throw Node leaves uncaught: its `Error:` line and exit 1.
fn uncaught(message: &str) -> i32 {
    error(&format!("Error: {message}"));
    1
}
