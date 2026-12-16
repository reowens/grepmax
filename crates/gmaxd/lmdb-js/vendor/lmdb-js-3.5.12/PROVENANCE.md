# lmdb-js 3.5.12 native inputs

These files come from [lmdb@3.5.12](https://registry.npmjs.org/lmdb/-/lmdb-3.5.12.tgz)
by Kris Zyp ([upstream repository](https://github.com/kriszyp/lmdb-js)).
The import used the locally cached npm archive, with the following integrity
value from `pnpm-lock.yaml` at `1e37845a0c05781c5ba1f4974aa9f44c7d39a436`.

```text
sha512-gACYSTzEzXK+8xWM8pa9Dxp7caSY5F7xfBj+Tyt4sw6yuXv1LPQhQOVeyQlIPF29/iNzgWAWivf+1cCCTYEUXA==
```

## Reproduce the subset

Verify the compressed archive against the SHA-512 above. Copy only the
regular files listed below, stripping the leading `package/` directory.
Keep the remaining paths and bytes unchanged. Compare each build input
with the corresponding SHA-256 in [build.rs](../../build.rs) (`PINNED`).
The package manager's version range alone cannot select these inputs.

| Directory | Build inputs | Upstream notices |
|---|---|---|
| Package root | None | `LICENSE` |
| `dependencies/lmdb/libraries/liblmdb/` | `mdb.c`, `lmdb.h`, `midl.c`, `midl.h`, `chacha8.c`, `chacha8.h` | `COPYRIGHT`, `LICENSE` |
| `dependencies/lz4/` | None | `LICENSE` (license overview) |
| `dependencies/lz4/lib/` | `lz4.c`, `lz4.h` | `LICENSE` |
| `dict/` | `dict.txt` | Package root license |

The package's `open.js` reads `dict/dict.txt` for compression. This is the
original 5,480-byte shared dictionary embedded by `lmdb-js-sys`. The
archive also contains `dict2.txt`, which is outside the pin list. The
archive provides no separate license file in `dict/`. Keep this dictionary
and the matching LZ4 sources together for existing compressed metadata.
The LMDB fork uses data format 2. Preserve source comments and the
[local LZ4 wrapper](../../lz4js.c) when updating the vendor directory.

Gmax adds this provenance record and [NOTICES.txt](NOTICES.txt) for
attributions in the source headers. The native packaging script includes
those attributions and the upstream notices in `THIRD-PARTY-NOTICES.txt`.
Keep the notice list in sync when deliberately changing the source pins.
