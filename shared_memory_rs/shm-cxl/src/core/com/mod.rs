pub mod opts;
pub mod ipc;
pub mod pipe;
pub mod mpi;

pub use opts::ComOptions;

// Implements MPI primitives
pub use mpi::*;
