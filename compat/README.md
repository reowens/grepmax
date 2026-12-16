# TypeScript compatibility tests

`compat/src/` holds application edits that existing white-box tests still
exercise. Keep each file at its original path relative to `src/`. These files
depend on modules from the historical checkout. They stay out of the tools
build and the npm package.

Use the repository's package commands from the project root.

- `pnpm test` runs Vitest. Append a test path to select a file.
- `pnpm test:watch` follows edits in `src/`, `compat/src/` and `tests/`.
- `pnpm run test:typecheck` checks the assembled sources and tests.
- `pnpm typecheck` checks the current tools under `src/` alone.

[The runner](../scripts/compat.cjs) extracts the pinned Git revision's `src/`
into a temporary directory. It copies that tree into a test workspace, then
copies today's `src/` and finally `compat/src/` over it. Tests keep their
original imports. Removing an edit in watch mode reveals the next available
version of that file. The runner removes the workspace on exit.

If local Git history lacks [the pinned revision](../crates/gmaxd/check/cli/inputs.mjs),
set `GMAX_TS_REFERENCE` to the absolute path of a separate, clean checkout
at that revision. Tests invoking native commands use `GMAX_BIN` or the
prepared `dist/gmax` in this repository.

Historical comparisons run the clean, prebuilt reference and the Rust
candidate separately. Never use the assembled test workspace as a reference.
Preserve pending feature edits here until their owners have moved the relevant
coverage to the native implementation.
