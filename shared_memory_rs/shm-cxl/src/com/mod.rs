pub mod opts;
pub use opts::ComOptions;

pub mod ipc;

pub mod mpi;
// Implements MPI primitives
pub use mpi::*;

pub mod pipe;

/// The C API for this crate
mod c_api;
