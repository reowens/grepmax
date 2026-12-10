//! Markdown document status: the parser (`markdown-status.ts`), the one-time
//! refresh of rows written before the `doc_status` column
//! (`markdown-status-refresh.ts`) and `gmaxd doc-status-refresh`, the
//! refresh alone for the checks.

pub mod cli;
pub mod refresh;
pub mod status;
