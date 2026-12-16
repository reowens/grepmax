//! `src/commands/log.ts`: git history for a path, or for the files that
//! define a symbol, with `getCommitHistory` from `src/lib/utils/git.ts`.

use super::common::*;
use crate::cli::footer::truthy;
use crate::cli::home::cwd;
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use indexmap::IndexSet;
use serde_json::{Value, json};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match log_command(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Log failed:", &f),
    }
}

/// `Commit` from `git.ts`.
#[derive(Debug, PartialEq)]
struct Commit {
    hash: String,
    author: String,
    iso_date: String,
    rel_date: String,
    subject: String,
    insertions: f64,
    deletions: f64,
    /// The paths of `numstatLines`; the counts are only summed.
    paths: Vec<String>,
}

impl Commit {
    fn short_hash(&self) -> String {
        self.hash.chars().take(7).collect()
    }
}

/// `CommitHistoryOpts`.
struct HistoryOpts<'a> {
    paths: &'a [String],
    limit: f64,
    since: Option<&'a str>,
    from: Option<&'a str>,
    author: Option<&'a str>,
    follow: bool,
}

/// The `git log` arguments `getCommitHistory` runs.
fn git_args(o: &HistoryOpts) -> Vec<String> {
    let mut args: Vec<String> =
        ["log", "--pretty=format:%x1e%H%x1f%aN%x1f%aI%x1f%ar%x1f%s", "--numstat"].map(String::from).to_vec();
    if o.follow && o.paths.len() == 1 {
        args.push("--follow".into());
    }
    if o.limit > 0.0 {
        args.push(format!("-n{}", js_number(o.limit)));
    }
    if let Some(since) = o.since {
        args.push(format!("--since={since}"));
    }
    if let Some(author) = o.author {
        args.push(format!("--author={author}"));
    }
    if let Some(from) = o.from {
        args.push(format!("{from}..HEAD"));
    }
    args.push("--".into());
    args.extend(o.paths.iter().cloned());
    args
}

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
/// `getCommitHistory`'s `maxBuffer`.
pub(crate) const GIT_MAX_BUFFER: usize = 16 * 1024 * 1024;

/// `execFileSync("git", args, {cwd, encoding: "utf-8", timeout, maxBuffer})`:
/// git's stderr reaches ours, and any failure (spawn, exit status, timeout,
/// output past the buffer) is `None`.
pub(crate) fn exec_git(args: &[String], dir: &str, max_buffer: usize) -> Option<String> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 65536];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => return Some(buf),
                Ok(n) if buf.len() + n > max_buffer => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
        }
    });
    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break None,
        }
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let out = reader.join().ok().flatten();
    match (status, out) {
        (Some(s), Some(out)) if s.success() => Some(String::from_utf8_lossy(&out).into_owned()),
        _ => None,
    }
}

/// `getCommitHistory(opts)`.
fn commit_history(o: &HistoryOpts, dir: &str) -> Vec<Commit> {
    if o.paths.is_empty() {
        return vec![];
    }
    exec_git(&git_args(o), dir, GIT_MAX_BUFFER).map(|out| parse_log(&out)).unwrap_or_default()
}

/// The record parsing half of `getCommitHistory`.
fn parse_log(output: &str) -> Vec<Commit> {
    let mut commits = Vec::new();
    for record in output.split('\x1e').filter(|r| !r.is_empty()) {
        let mut lines = record.split('\n');
        let header: Vec<&str> = lines.next().unwrap_or("").split('\x1f').collect();
        if header.len() < 5 {
            continue;
        }
        let (mut insertions, mut deletions) = (0.0, 0.0);
        let mut paths = Vec::new();
        for line in lines {
            let line = trim(line);
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            // Binary diffs report '-' for added/removed; treat as 0.
            let count = |p: &str| if p == "-" { 0.0 } else { parse_int(p) };
            let (added, removed) = (count(parts[0]), count(parts[1]));
            if added.is_finite() {
                insertions += added;
            }
            if removed.is_finite() {
                deletions += removed;
            }
            paths.push(parts[2..].join("\t"));
        }
        commits.push(Commit {
            hash: header[0].into(),
            author: header[1].into(),
            iso_date: header[2].into(),
            rel_date: header[3].into(),
            subject: header[4].into(),
            insertions,
            deletions,
            paths,
        });
    }
    commits
}

/// `relativize(p, projectRoot)`.
fn relativize(p: &str, root: &str) -> String {
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    p.strip_prefix(&prefix).unwrap_or(p).to_string()
}

/// The commit's paths among the targets, relative to the project.
fn touched(c: &Commit, root: &str, targets: &IndexSet<String>) -> Vec<String> {
    c.paths
        .iter()
        .filter(|p| targets.contains(*p) || targets.contains(&crate::paths::resolve(root, p)))
        .map(|p| relativize(p, root))
        .collect()
}

/// `printHuman(commits, projectRoot, targetPaths)`.
fn human_lines(commits: &[Commit], root: &str, targets: Option<&IndexSet<String>>, st: Style) -> Vec<String> {
    let mut lines = Vec::new();
    for c in commits {
        lines.push(format!(
            "{}  {}  {}  {}",
            st.yellow(&c.short_hash()),
            c.author,
            st.dim(&c.rel_date),
            st.bold(&c.subject)
        ));
        let n = c.paths.len();
        let stat = format!(
            "{n} file{} changed, +{} / -{}",
            if n == 1 { "" } else { "s" },
            js_number(c.insertions),
            js_number(c.deletions)
        );
        lines.push(format!("  {}", st.dim(&stat)));
        if let Some(targets) = targets.filter(|t| t.len() > 1) {
            let via = touched(c, root, targets);
            if !via.is_empty() {
                lines.push(format!("  {}", st.dim(&format!("via: {}", via.join(", ")))));
            }
        }
        lines.push(String::new());
    }
    lines
}

/// `printAgent(commits, projectRoot, targetPaths)`.
fn agent_lines(commits: &[Commit], root: &str, targets: Option<&IndexSet<String>>) -> Vec<String> {
    let targets = targets.filter(|t| !t.is_empty());
    commits
        .iter()
        .map(|c| {
            let via = targets.map(|t| touched(c, root, t).join(",")).unwrap_or_default();
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{via}",
                c.short_hash(),
                c.iso_date,
                c.author,
                c.subject.replace('\t', " "),
                c.paths.len(),
                js_number(c.insertions),
                js_number(c.deletions)
            )
        })
        .collect()
}

fn log_command(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let target = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let limit = parse_int(opt_str(inv, "limit").filter(|l| !l.is_empty()).unwrap_or("20"));
    let limit = if limit.is_nan() { limit } else { limit.max(1.0).min(200.0) };
    let given = |name: &str| opt_str(inv, name).filter(|v| !v.is_empty());
    let st = Style::stdout();
    let project_root = find_project_root(root);

    // 1. The argument as a path, against the project root and then the cwd.
    let resolved = [crate::paths::resolve(&project_root, &target), crate::paths::resolve(&cwd(), &target)]
        .into_iter()
        .find(|c| std::path::Path::new(c).exists());
    if let Some(resolved) = resolved {
        if crate::walk::private::target_blocked(&resolved) {
            return Err(Failure::Error(crate::walk::private::READ_REFUSAL.into()));
        }
        let is_dir = std::fs::metadata(&resolved).is_ok_and(|m| m.is_dir());
        let paths = [resolved.clone()];
        let opts = HistoryOpts {
            paths: &paths,
            limit,
            since: given("since"),
            from: given("from"),
            author: given("author"),
            follow: !is_dir && inv.opts.get("follow") != Some(&Value::Bool(false)),
        };
        let commits = commit_history(&opts, &project_root);
        if commits.is_empty() {
            log(&if agent { String::new() } else { format!("No commits found for {}.", relativize(&resolved, &project_root)) });
        } else if agent {
            log(&agent_lines(&commits, &project_root, None).join("\n"));
        } else {
            log(&human_lines(&commits, &project_root, None, st).join("\n"));
        }
        return Ok(0);
    }

    // 2. The argument as a symbol: the files that define it.
    ensure_project_paths(&project_root);
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;
    let rows = read_rows(
        "log",
        &project_root,
        &scope,
        &["path"],
        json!([{"kind": "definedSymbol", "symbol": target}]),
        Some(50),
    )?;
    let symbol_paths: IndexSet<String> = rows
        .into_iter()
        .next()
        .unwrap_or_default()
        .iter()
        .filter(|row| truthy(row.get("path")))
        .map(|row| s(row.get("path")))
        .filter(|p| !p.is_empty())
        .collect();
    if symbol_paths.is_empty() {
        error(&format!("gmax log: no file or symbol matched '{target}'"));
        if !agent {
            error("");
            error("Try `gmax search <term>` to find a symbol, or pass a file path.");
        }
        return Ok(1);
    }

    let paths: Vec<String> = symbol_paths.iter().cloned().collect();
    let opts = HistoryOpts {
        paths: &paths,
        limit,
        since: given("since"),
        from: given("from"),
        author: given("author"),
        follow: false,
    };
    let commits = commit_history(&opts, &project_root);
    if commits.is_empty() {
        log(&if agent { String::new() } else { format!("No commits found touching defining files for symbol '{target}'.") });
        return Ok(0);
    }
    if agent {
        log(&agent_lines(&commits, &project_root, Some(&symbol_paths)).join("\n"));
    } else {
        let mut lines = Vec::new();
        if symbol_paths.len() > 1 {
            lines.push(st.dim(&format!("// '{target}' defined in {} files; commits merged by hash.", symbol_paths.len())));
            lines.push(String::new());
        }
        lines.extend(human_lines(&commits, &project_root, Some(&symbol_paths), st));
        log(&lines.join("\n"));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Style {
        Style { on: false }
    }

    fn sample() -> String {
        concat!(
            "\x1eabcdef1234567\x1fAda\x1f2022-02-02T10:00:00+00:00\x1f4 years ago\x1fGrow\tit\n",
            "3\t1\tsrc/math.ts\n-\t-\tsrc/logo.png\n 2\t0\tsrc/a\tb.ts \n\n",
            "\x1e0123456789\x1fBob\x1fx\x1fy\x1fOne\n1\t0\tsrc/{old => new}.ts\nbad line\n",
            "\x1eshort\x1fheader\n",
        )
        .to_string()
    }

    #[test]
    fn parses_records_like_git_ts() {
        let commits = parse_log(&sample());
        assert_eq!(commits.len(), 2);
        let c = &commits[0];
        assert_eq!(c.short_hash(), "abcdef1");
        assert_eq!(c.subject, "Grow\tit");
        assert_eq!(c.paths, vec!["src/math.ts", "src/logo.png", "src/a\tb.ts"]);
        assert_eq!((c.insertions, c.deletions), (5.0, 1.0));
        assert_eq!(commits[1].paths, vec!["src/{old => new}.ts"]);
    }

    #[test]
    fn git_args_follow_only_one_path_and_skip_nan_limit() {
        let one = ["/r/a.ts".to_string()];
        let two = ["/r/a.ts".to_string(), "/r/b.ts".to_string()];
        let o = HistoryOpts { paths: &one, limit: 20.0, since: Some("2 weeks ago"), from: Some("v1"), author: Some("Ada"), follow: true };
        assert_eq!(
            git_args(&o)[2..],
            ["--numstat", "--follow", "-n20", "--since=2 weeks ago", "--author=Ada", "v1..HEAD", "--", "/r/a.ts"]
        );
        let o = HistoryOpts { paths: &two, limit: f64::NAN, since: None, from: None, author: None, follow: true };
        assert_eq!(git_args(&o)[2..], ["--numstat", "--", "/r/a.ts", "/r/b.ts"]);
    }

    #[test]
    fn multi_file_symbol_prints_via_and_agent_touched() {
        let commits = parse_log(&sample());
        let targets: IndexSet<String> = ["/r/src/math.ts".to_string(), "src/logo.png".to_string()].into_iter().collect();
        let human = human_lines(&commits[..1], "/r", Some(&targets), plain());
        assert_eq!(
            human,
            vec!["abcdef1  Ada  4 years ago  Grow\tit", "  3 files changed, +5 / -1", "  via: src/math.ts, src/logo.png", ""]
        );
        let one: IndexSet<String> = ["/r/src/math.ts".to_string()].into_iter().collect();
        assert_eq!(human_lines(&commits[1..], "/r", Some(&one), plain()), vec!["0123456  Bob  y  One", "  1 file changed, +1 / -0", ""]);
        assert_eq!(
            agent_lines(&commits, "/r", Some(&targets)),
            vec![
                "abcdef1\t2022-02-02T10:00:00+00:00\tAda\tGrow it\t3\t5\t1\tsrc/math.ts,src/logo.png",
                "0123456\tx\tBob\tOne\t1\t1\t0\t"
            ]
        );
    }

    #[test]
    fn relativize_keeps_outside_paths() {
        assert_eq!(relativize("/r/src/a.ts", "/r"), "src/a.ts");
        assert_eq!(relativize("/r/src/a.ts", "/r/"), "src/a.ts");
        assert_eq!(relativize("/rx/a.ts", "/r"), "/rx/a.ts");
    }
}
