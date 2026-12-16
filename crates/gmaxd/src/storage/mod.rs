//! Ordinary store admission and explicit owner management. Provider sessions
//! cannot authorize ordinary clients. Reservations always block plaintext opens.
pub mod preflight;
#[cfg(target_os = "linux")]
mod enrollment;
#[cfg(target_os = "linux")]
mod kernel;
#[cfg(target_os = "linux")]
mod shared;
#[cfg(target_os = "linux")]
pub(crate) use shared::DatabasePermit;

mod policy;
#[cfg(target_os = "linux")]
use policy::metadata;
pub use policy::{MARKER, REFUSAL, ROUTE_ERROR, Route, excluded, lance, ordinary, routes};

use std::path::Path;
#[cfg(test)]
use {policy::clear, std::fs, std::path::PathBuf};

const USAGE: &str = "Usage: gmax storage preflight <existing-parent> [--json]
       gmax storage private-preflight <source-root> [--json]
       gmax storage provision <existing-parent>
       gmax storage unlock <existing-parent> <id> [--database]
       gmax storage <status|lock|recover> <existing-parent> <id>

Private preflight is diagnostic only. Enrollment is disabled.
For experimental shared homes, --database creates or opens
the supervised native databases. No migration or ordinary client access.
Provision and unlock require a foreground terminal. Press Enter to lock.";

pub fn run(args: &[String]) -> i32 {
    if args.first().is_some_and(|s| s == "preflight") {
        return preflight::run(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "private-preflight") {
        #[cfg(target_os = "linux")]
        return enrollment::run(&args[1..]);
        #[cfg(not(target_os = "linux"))]
        {
            eprintln!("Private enrollment preflight requires Linux.");
            return 1;
        }
    }
    let (args, database) = match args {
        [a, _, _, flag] if a == "unlock" && flag == "--database" => (&args[..3], true),
        _ => (args, false),
    };
    let (action, parent, id) = match args {
        [] => { println!("{USAGE}"); return 0 }
        [s] if s == "--help" || s == "-h" => { println!("{USAGE}"); return 0 }
        [a, p] if a == "provision" => (a, p, None),
        [a, p, id] if matches!(a.as_str(), "status" | "unlock" | "lock" | "recover")
            && id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                (a, p, Some(id.as_str())),
        _ => { eprintln!("{USAGE}"); return 2 }
    };
    if parent.is_empty() || parent.starts_with('-') { eprintln!("{USAGE}"); return 2 }
    #[cfg(target_os = "linux")]
    {
        shared::run(action, Path::new(parent), id, database)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (action, id, database);
        eprintln!("Encrypted shared storage requires Linux.");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmax-store-policy-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn marked_store_is_denied_before_creating_leases_or_descendants() {
        let root = temp();
        let store = root.join(".gmax-store");
        fs::create_dir(&store).unwrap();
        let records = root.join("records");
        let data = store.join("lancedb");
        assert!(clear(&data, &records).unwrap());
        fs::write(store.join(MARKER), "").unwrap();
        assert!(!clear(&data, &records).unwrap());
        assert!(crate::lease::StoreLease::acquire_shared(crate::lease::Options::new(&data)).is_err());
        assert!(!data.exists() && !store.join("lancedb.lease").exists());
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&store, &alias).unwrap();
            assert!(!clear(&alias.join("cache/meta.lmdb"), &records).unwrap());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn host_record_survives_a_missing_destination() {
        let root = temp();
        let records = root.join("records");
        let missing = root.join("missing");
        fs::create_dir(&records).unwrap();
        let digest = crate::chunk::sha256_hex(missing.to_str().unwrap().as_bytes());
        fs::write(records.join(digest), "").unwrap();
        assert!(!clear(&missing.join("cache/meta.lmdb"), &records).unwrap());
        assert!(clear(&root.join("standard"), &records).unwrap());
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn damaged_routes_never_mean_primary() {
        let root = temp();
        let file = root.join("stores.json");
        assert!(routes(&file).unwrap().is_empty());
        let route = serde_json::json!({"prefix": root.join("repo"), "home": root.join("home")});
        fs::write(&file, serde_json::json!({"stores": [&route]}).to_string()).unwrap();
        assert_eq!(routes(&file).unwrap().len(), 1);
        for invalid in [
            "{".to_string(),
            serde_json::json!({"stores": [&route, &route]}).to_string(),
            serde_json::json!({"stores": [&route, {"prefix": "relative"}]}).to_string(),
            serde_json::json!({"stores": [{"prefix": root, "home": root, "mode": "private"}]}).to_string(),
        ] {
            fs::write(&file, invalid).unwrap();
            assert!(routes(&file).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
