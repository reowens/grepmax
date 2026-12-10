//! What a paused daemon still answers that the active paths do not:
//! [`search`] is `searchPausedIndex` (`src/lib/daemon/paused-reads.ts`), the
//! keyword-only search over the full-text index that already exists.

pub mod search;
