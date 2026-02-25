pub mod error;
pub mod header;
pub mod mapping;

pub use error::{Result, ShmError};
pub use header::{AllocatorHeader, ShmObj, ShmOffset, ALLOCATOR_MAGIC};
pub use mapping::{clflush, flush_range, lfence, sfence, ShmRegion};
