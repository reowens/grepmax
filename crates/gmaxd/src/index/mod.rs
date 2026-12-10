//! The real indexing path (R6-2d3): the worker step both paths share, the
//! one-shot full index (`initialSync`), the batch processor and the
//! MetaCache port they write through.

pub mod cli;
pub mod coherence;
pub mod meta_port;
pub mod pool;
pub mod processor;
pub mod sync;
pub mod worker;
