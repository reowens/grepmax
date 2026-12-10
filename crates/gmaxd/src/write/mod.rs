//! The write path's rows (R6-2d1): the store write half of
//! `src/lib/store/vector-db.ts` (`table`), row keeping with step B and
//! embedding reuse from `kept-rows.ts`, `embedding-reuse.ts` and
//! `prepared-chunks.ts` (`rows`), and `gmaxd replay`, which applies a list of
//! file states to a store copy the way the batch processor writes a live file
//! (`replay`).
//!
//! Not here: the store lease (`src/lease/`) and MetaCache writes (`src/meta/`).

pub mod index_check;
pub mod replay;
pub mod rows;
pub mod table;
