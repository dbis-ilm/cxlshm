use std::process;
use std::sync::OnceLock;

/// Process-wide host identifier. Set once during IpcEndpoint::open.
/// Defaults to 0 if never set (single-host scenarios).
static LOCAL_HOST_ID: OnceLock<usize> = OnceLock::new();

/// Used to represent ownership of non local memory allocations.
/// Ownership is tracked on a process + host basis.
/// So from the point of view of a process all memory allocated via this library
/// is owned by the calling process.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerID {
    pub host: usize,
    pub proc: u32,
}

impl PeerID {
    /// Returns the PeerID of the calling process
    pub fn whoami() -> Self {
        PeerID {
            host: *LOCAL_HOST_ID.get().unwrap_or(&0),
            proc: process::id(),
        }
    }

    pub fn set_local_host(host: usize) -> Result<(), usize> {
        LOCAL_HOST_ID.set(host)
    }

    pub fn eq(&self, other: &PeerID) -> bool {
        self.host == other.host && self.proc == other.proc
    }
    pub fn neq(&self, other: &PeerID) -> bool {
        !self.eq(other)
    }
}
