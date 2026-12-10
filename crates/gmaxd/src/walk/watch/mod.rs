//! The watcher (`watcher.ts`, `watcher-core.ts`, `watcher-ignore.ts`,
//! `watcher-errors.ts`, `watcher-recovery.ts`) and the queue in front of the
//! batch processor (`batch-processor.ts`).

pub mod cli;
pub mod control;
pub mod dry;
pub mod errors;
pub mod hold;
pub mod ignore;
pub mod native;
pub mod picomatch;
pub mod queue;
pub mod recovery;
pub mod subscription;
