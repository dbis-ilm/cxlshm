pub mod cxl;

// The base crate
pub mod core;
// Implements MPI primitives
pub mod mpi;
// Implements IP-over-CXL
pub mod ip;

pub mod utils;
pub mod error;

pub use error::{Result, ShmError};

pub use allocator_api2;
