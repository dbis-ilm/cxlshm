use std::process;

/// Used to represent ownership of non local memory allocations.
/// Ownership is tracked on a process + host basis.
/// So from the point of view of a process all memory allocated via this library
/// is owned by the calling process.
#[repr(C)]
#[derive(Debug)]
pub struct PeerID {
    pub host: usize,
    pub proc: u32,
}

impl PeerID {
    /// Returns the PeerID of the calling process
    pub fn whoami() -> Self {
        PeerID {
            host: 0,
            proc: process::id(),
        }
    }

    pub fn eq(&self, other: &PeerID) -> bool {
        self.host == other.host && self.proc == other.proc
    }
    pub fn neq(&self, other: &PeerID) -> bool {
        !self.eq(other)
    }
}
