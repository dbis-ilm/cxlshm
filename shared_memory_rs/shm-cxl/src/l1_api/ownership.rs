/// Used to represent ownership of non local memory allocations.
/// Ownership is tracked on a process + host basis.
/// So from the point of view of a process all memory allocated via this library
/// is owned by the calling process.
pub struct PeerID {
    pub host: usize,
    pub proc: usize,
}

impl PeerID {
    /// Returns the PeerID of the calling process
    pub fn whoami() -> Self {
        PeerID { host: 0, proc: 0 } // TODO make this make sense
    }

    pub fn eq(&self, other: &PeerID) -> bool {
        self.host == other.host && self.proc == other.proc
    }
    pub fn neq(&self, other: &PeerID) -> bool {
        !self.eq(other)
    }
}
