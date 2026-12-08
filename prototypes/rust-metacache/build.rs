// Builds the LMDB C library that the `lmdb` npm package (lmdb-js) vendors.
// lmdb-js writes data format version 2; stock LMDB 0.9 (heed, lmdb-rkv)
// reads version 1 and mdb.master3 (heed3) reads version 3, so neither opens
// a gmax meta.lmdb. Compiling the same sources with the same defines as
// lmdb-js's binding.gyp gives a reader for the exact on-disk format.
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let lmdb_js = std::env::var("GMAX_LMDB_JS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("../../node_modules/lmdb"));
    let src = lmdb_js.join("dependencies/lmdb/libraries/liblmdb");
    assert!(
        src.join("mdb.c").exists(),
        "lmdb-js sources not found at {}; run pnpm install in the gmax repo or set GMAX_LMDB_JS_DIR",
        src.display()
    );
    cc::Build::new()
        .file(src.join("mdb.c"))
        .file(src.join("midl.c"))
        .file(src.join("chacha8.c"))
        .include(&src)
        .define("MDB_MAXKEYSIZE", "0")
        .define("MDB_USE_ROBUST", None)
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-sign-compare")
        .flag_if_supported("-Wno-implicit-fallthrough")
        .flag_if_supported("-Wno-unused-but-set-variable")
        .warnings(false)
        .opt_level(2)
        .compile("lmdbjs");
    println!("cargo:rustc-link-lib=pthread");
    println!("cargo:rustc-env=GMAX_LMDB_JS_DICT={}", lmdb_js.join("dict/dict.txt").display());
    println!("cargo:rerun-if-changed={}", src.join("mdb.c").display());
    println!("cargo:rerun-if-env-changed=GMAX_LMDB_JS_DIR");
}
