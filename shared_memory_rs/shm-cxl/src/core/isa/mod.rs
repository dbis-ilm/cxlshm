pub mod primitives;
pub mod primitives_sync;

pub use primitives::*;
pub use primitives_sync::*;

pub const CXL_PREFETCHS_MAGIC_NOP: usize = 4;
