pub mod error;
pub mod header;
pub mod mapping;
pub mod mutex;
pub mod primitives;
pub mod utils;

pub use error::{Result, ShmError};
pub use header::{ALLOCATOR_MAGIC, AllocatorHeader, ShmObj, ShmOffset};
pub use mapping::{ShmRegion, clflush, flush_range, lfence, sfence};
