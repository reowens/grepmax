//! Finds the published tree-sitter-kotlin 0.3.8 crate (checked against its
//! crates.io checksum), unpacks it under OUT_DIR and compiles its C sources.
use std::path::{Path, PathBuf};
use std::process::Command;

const CRATE: &str = "tree-sitter-kotlin-0.3.8";
const SHA256: &str = "54ff60aeb036f5762515ceb31404512ea4f9599764bcd3857074bb82867bdd34";
const URL: &str = "https://static.crates.io/crates/tree-sitter-kotlin/tree-sitter-kotlin-0.3.8.crate";

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join(".cargo"))
}

fn cached_crate() -> Option<PathBuf> {
    let cache = cargo_home().join("registry/cache");
    std::fs::read_dir(cache).ok()?.flatten().map(|d| d.path().join(format!("{CRATE}.crate"))).find(|p| p.exists())
}

fn sha256(path: &Path) -> String {
    let out = Command::new("sha256sum").arg(path).output().expect("sha256sum");
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_string()
}

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let archive = match cached_crate() {
        Some(p) => p,
        None => {
            let p = out.join(format!("{CRATE}.crate"));
            let ok = Command::new("curl").args(["-sSfL", "-o"]).arg(&p).arg(URL).status().is_ok_and(|s| s.success());
            assert!(ok, "could not download {URL}");
            p
        }
    };
    assert_eq!(sha256(&archive), SHA256, "{} is not the published {CRATE}", archive.display());
    let ok = Command::new("tar").arg("xzf").arg(&archive).arg("-C").arg(&out).status().is_ok_and(|s| s.success());
    assert!(ok, "could not unpack {}", archive.display());
    let src = out.join(CRATE).join("src");
    cc::Build::new()
        .include(&src)
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-unused-but-set-variable")
        .flag_if_supported("-Wno-trigraphs")
        .file(src.join("parser.c"))
        .file(src.join("scanner.c"))
        .compile("tree-sitter-kotlin");
    println!("cargo:rerun-if-changed=build.rs");
}
