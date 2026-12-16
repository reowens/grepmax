//! Native session hooks for Claude Code, Factory Droid and OpenCode. Both the CLI
//! and daemon entry accept `hook <name>` and read the event from stdin.

mod input;
mod lease;
mod pre_grep;

use super::footer::truthy;
use super::repo_status::{Audience, format_repo_context, get_repo_status, session_audience};
use input::{Crash, Dir, field, read_hook_input};
use lease::Leases;
use serde_json::{Map, Value, json};

const USAGE: &str = "usage: gmaxd hook <start|stop|droid-start|droid-stop|opencode-start|opencode-stop|opencode-skill|cwd-changed|subagent-start|pre-grep|activity|repo-status|watch-lease>";

pub fn run(argv: &[String]) -> i32 {
    let result = match argv.first().map(String::as_str) {
        Some("start") => start(),
        Some("stop") => stop(),
        Some("droid-start") => host_lease("droid", true),
        Some("droid-stop") => host_lease("droid", false),
        Some("opencode-start") => host_lease("opencode", true),
        Some("opencode-stop") => host_lease("opencode", false),
        Some("opencode-skill") => {
            let skill = super::admin::install_util::load_skill(&["Semantic code search. Run gmax 'query' --agent"]);
            super::out::stdout(&skill);
            Ok(())
        }
        Some("cwd-changed") => cwd_changed(),
        Some("subagent-start") => subagent_start(),
        Some("pre-grep") => pre_grep::run(),
        Some("activity") => activity(),
        // Modules with no main: run directly, Node reads nothing and exits.
        Some("repo-status" | "watch-lease") => Ok(()),
        _ => {
            super::out::error(USAGE);
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(Crash(line)) => {
            super::out::error(&line);
            1
        }
    }
}

/// `process.stdout.write(JSON.stringify({ hookSpecificOutput: ... }))`.
fn emit(event: &str, context: &str) {
    let body = json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": context}});
    super::out::stdout(&super::out::json_stringify(&body));
}

/// `noPersonAt()`: the session's audience from `CLAUDE_CODE_ENTRYPOINT`.
fn session() -> Audience {
    session_audience(std::env::var("CLAUDE_CODE_ENTRYPOINT").ok().as_deref())
}

/// `getRepoStatus(dir)`.
fn repo_status(dir: &Dir) -> Result<Map<String, Value>, Crash> {
    Ok(get_repo_status(Some(&dir.status_path()?)))
}

// These hosts expect a quiet command. An unidentified session cannot safely
// own or release a watch. Never fall back to stopping all clients.
fn host_lease(host: &str, starting: bool) -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let Some(id) = input.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let cwd = Dir::first_truthy(&[input.get("cwd")]);
    let session = json!({"session_id": format!("{host}:{id}")});
    let leases = Leases::active_home();
    if starting {
        leases.ensure(&session, &cwd, true, false)?;
    } else {
        leases.release(&session, &cwd)?;
    }
    Ok(())
}

/// `start.js`: take the session's lease (only in a registered project) and
/// report the repo, side by side.
fn start() -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let cwd = Dir::first_truthy(&[field(&input, "cwd")?]);
    let leases = Leases::from_env();
    let leasing = leases.registered_root_for(&cwd).is_some();
    let (leased, status) = std::thread::scope(|s| {
        let lease = leasing.then(|| s.spawn(|| leases.ensure(&input, &cwd, true, false)));
        let status = repo_status(&cwd);
        let leased = lease.map(|h| h.join().unwrap_or(Ok(false)));
        (leased, status)
    });
    let leased = leased.transpose()?;
    let mut context = format_repo_context(&status?, session());
    if leased == Some(false) && truthy(input.get("session_id")) && !leases.autostart_disabled() {
        context.push_str("\nGmax has not confirmed this session's watch lease yet (daemon offline, starting or slow to answer); later activity retries it.");
    }
    emit("SessionStart", &context);
    Ok(())
}

/// `stop.js`: release this session's lease. It never stops the daemon.
fn stop() -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let cwd = Dir::first_truthy(&[field(&input, "cwd")?]);
    Leases::from_env().release(&input, &cwd)?;
    Ok(())
}

/// `cwd-changed.js`: keep the daemon watching the project the session is in
/// now, and let go of the one it left.
fn cwd_changed() -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let new_cwd = Dir::first_truthy(&[field(&input, "new_cwd")?, input.get("cwd")]);
    let leases = Leases::from_env();
    if let Some(old) = input.get("old_cwd").filter(|v| truthy(Some(*v))) {
        let old = Dir::of(old);
        if let Some(old_root) = leases.registered_root_for(&old)
            && Some(old_root) != leases.registered_root_for(&new_cwd)
        {
            leases.release(&input, &old)?;
        }
    }
    leases.ensure(&input, &new_cwd, true, false)?;
    emit("CwdChanged", &format_repo_context(&repo_status(&new_cwd)?, session()));
    Ok(())
}

const SKIP_AGENT_TYPES: [&str; 2] = ["grepmax:semantic-explore", "statusline-setup"];

/// `subagent-start.js`: the status line alone (and, for a repo with no index,
/// not to index it); the MCP server instructions carry the search advice.
fn subagent_start() -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let agent_type = field(&input, "agent_type")?.filter(|v| truthy(Some(*v)));
    let skip = match agent_type {
        None => false,
        Some(Value::String(t)) => SKIP_AGENT_TYPES.iter().any(|s| t.contains(s)),
        Some(Value::Array(items)) => SKIP_AGENT_TYPES.iter().any(|s| items.iter().any(|i| i.as_str() == Some(s))),
        Some(_) => return Err(Crash("TypeError: agentType.includes is not a function".into())),
    };
    if skip {
        return Ok(());
    }
    let cwd = Dir::first_truthy(&[input.get("cwd")]);
    emit("SubagentStart", &format_repo_context(&repo_status(&cwd)?, Audience::Subagent));
    Ok(())
}

/// `activity.js`: a throttled renewal on each turn and Bash call.
fn activity() -> Result<(), Crash> {
    let input = read_hook_input(1000);
    let cwd = Dir::first_truthy(&[field(&input, "cwd")?]);
    Leases::from_env().ensure(&input, &cwd, true, true)?;
    Ok(())
}
