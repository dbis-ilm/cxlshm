/// A PeerID is used to identify the machine and allocator that owns an allocation.
/// Once shared between allocators this is used to determine who is
/// responsible for freeing allocations.
///
/// It also contains free space to allow higher level APIs to set their
/// own identifiers within this ID srtucutre.
///
/// u128: | machine_id: u16 | alloc_id: u16 | Custom |
///
#[repr(C)]
#[derive(Debug)]
pub struct PeerID {
    pub machine_id: u16,
    pub alloc_id: u16,
    // Higher level APIs can use this however they want
    pub other: [u32; 3],
}

impl PeerID {
    /// Returns the PeerID of the calling process assuming OS allocation
    pub fn whoami() -> Self {
        PeerID {
            machine_id: 0, // TODO
            alloc_id: 0,
            other: [0,0,0], // TODO
        }
    }

    pub fn to_bytes(&self) -> [u64; 2]{
        let p1: u64 = (self.machine_id as u64) << 48 | (self.alloc_id as u64) << 32 | self.other[0] as u64;
        let p2: u64 = (self.other[1] as u64) << 32 | self.other[2] as u64;
        [p1, p2]
    }

    pub fn eq(&self, other: &PeerID) -> bool {
        self.machine_id == other.machine_id && self.alloc_id == other.alloc_id
    }
    pub fn neq(&self, other: &PeerID) -> bool {
        !self.eq(other)
    }
}
