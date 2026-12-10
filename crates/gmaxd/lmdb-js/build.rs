//! Compiles liblmdb from lmdb-js 3.5.12 (`node_modules/lmdb` in the gmax
//! repo, or `GMAX_LMDB_JS_DIR`) with `MDB_MAXKEYSIZE=0` and `MDB_USE_ROBUST`,
//! as its binding.gyp does on Linux. Every source is checked against the
//! 3.5.12 release's checksum, so a package upgrade cannot change the on-disk
//! or lock-file format unnoticed. Its LZ4 (`dependencies/lz4/lib`), also
//! pinned, is compiled through `lz4js.c`.
use std::path::{Path, PathBuf};
use std::process::Command;

const PINNED: &[(&str, &str)] = &[
    ("dependencies/lmdb/libraries/liblmdb/mdb.c", "24f71e088da67e76eebacf11e201a8524cdc8b7e614de7a87189f833eca409b4"),
    ("dependencies/lmdb/libraries/liblmdb/midl.c", "06250761c2ae44dd82b37c4ca62455cf4e85c74388325f413dd8dbe9fe4446f2"),
    ("dependencies/lmdb/libraries/liblmdb/chacha8.c", "91ed1e0e156d92b679d407aec4ed89fbd1108dccdddd8fecf1e07fd0b9b15924"),
    ("dependencies/lmdb/libraries/liblmdb/lmdb.h", "cbddaf961e0c9175696c5945ab1fa5cc91d33cff5ba178ba853693275257783f"),
    ("dependencies/lmdb/libraries/liblmdb/midl.h", "29fc745755226b890f14fa9a79282f9b5aef4a031951773a1fe62c04dbab052d"),
    ("dependencies/lmdb/libraries/liblmdb/chacha8.h", "de4f7ddf454bc0dc091d3be372fb8ca2c9f52632bd88771a93a77ead038121c7"),
    ("dict/dict.txt", "7ce5943f129acb0603ee487a1f45b358b8ddf829a6814be32e42286d31928104"),
    ("dependencies/lz4/lib/lz4.c", "aba04f8c20e7f7396bed55e0ee041f762d9ee123e175d1b48cf8a9533a360074"),
    ("dependencies/lz4/lib/lz4.h", "774f26afe507c3ea4e781faca51dfcad719f60804526cef7fe223e3c3e534eef"),
];

fn sha256(path: &Path) -> String {
    let out = Command::new("sha256sum").arg(path).output().expect("sha256sum");
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_string()
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let lmdb_js = std::env::var("GMAX_LMDB_JS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("../../../node_modules/lmdb"));
    for (rel, sum) in PINNED {
        let file = lmdb_js.join(rel);
        assert!(
            file.exists(),
            "{} not found; run pnpm install in the gmax repo or set GMAX_LMDB_JS_DIR to lmdb-js 3.5.12",
            file.display()
        );
        assert_eq!(&sha256(&file), sum, "{} is not lmdb-js 3.5.12's", file.display());
        println!("cargo:rerun-if-changed={}", file.display());
    }
    let src = lmdb_js.join("dependencies/lmdb/libraries/liblmdb");
    cc::Build::new()
        .file(src.join("mdb.c"))
        .file(src.join("midl.c"))
        .file(src.join("chacha8.c"))
        .include(&src)
        .define("MDB_MAXKEYSIZE", "0")
        .define("MDB_USE_ROBUST", None)
        .warnings(false)
        .opt_level(3)
        .compile("lmdbjs");
    cc::Build::new()
        .file(manifest.join("lz4js.c"))
        .include(lmdb_js.join("dependencies/lz4/lib"))
        .warnings(false)
        .opt_level(3)
        .compile("lmdbjslz4");
    println!("cargo:rerun-if-changed={}", manifest.join("lz4js.c").display());
    println!("cargo:rustc-link-lib=pthread");
    println!("cargo:rustc-env=LMDB_JS_DICT={}", lmdb_js.join("dict/dict.txt").display());
    println!("cargo:rerun-if-env-changed=GMAX_LMDB_JS_DIR");
}
