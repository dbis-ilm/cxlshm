use crate::cxl_write;
use crate::error::ShmError;
use crate::l0_api::primitives::{Cacheline, cxl_read_cacheline};
use llfree::TreesLock;
use log::debug;

/// Mutex is a lock that guarantees mutual exclusion when used on CXL shared memory.
/// lock/unclock a blocking.
///
pub trait CXLMutex {
    /// By default all CXL shared memory locks will use consective cacheline starting from the given base_ptr.
    fn init(base_ptr: *mut Cacheline, id: usize) -> Result<Self, Box<dyn std::error::Error>>
    where
        Self: Sized;
    /// Blocking call to get the lock.
    fn lock(&self);
    /// Unlock the lock.
    fn unlock(&self);
}

/// Implementations
///
/// 2 Hosts
///

/// At the moment we only support two participants for a CXL shared memory lock.
const MAX_ID: usize = 2;

/// Implementaiton of a classic Dekker mutex Algorithm.
#[derive(Debug)]
pub struct DekkersLock {
    /// local ID
    id: usize,
    /// CXL resident memory
    wants_to_enter: [*mut Cacheline; MAX_ID],
    turn: *mut Cacheline,
}

impl CXLMutex for DekkersLock {
    fn init(base_ptr: *mut Cacheline, id: usize) -> Result<Self, Box<dyn std::error::Error>> {
        if id >= MAX_ID {
            return Err(ShmError::GenericError("id cant exceed MAX_ID".to_owned()).into());
        }

        let l = DekkersLock {
            id,
            turn: base_ptr,
            wants_to_enter: [unsafe { base_ptr.offset(1) }, unsafe { base_ptr.offset(2) }],
        };

        cxl_write!((l.wants_to_enter[l.id], 0), (l.turn, 0));

        Ok(l)
    }
    fn lock(&self) {
        let other_id: u64 = self.id as u64 ^ 1;

        cxl_write!((self.wants_to_enter[self.id], 1));

        while cxl_read_cacheline(self.wants_to_enter[other_id as usize]).d[0] != 0 {
            if cxl_read_cacheline(self.turn).d[0] == other_id {
                cxl_write!((self.wants_to_enter[self.id], 0));

                while cxl_read_cacheline(self.turn).d[0] == other_id {}

                cxl_write!((self.wants_to_enter[self.id], 1));
            }
        }
    }
    fn unlock(&self) {
        cxl_write!(
            (self.wants_to_enter[self.id], 0),
            (self.turn, self.id as u64 ^ 1)
        );
    }
}

/// All state is stored on CXL so its safe to send pointer around as long
/// as we dont remove the lock from the shared memory.
unsafe impl Send for DekkersLock {}
unsafe impl Sync for DekkersLock {}

/// Implementaiton of a Peterson mutex Algorithm.
/// TODO apparently not correct on non x86 ISA? -> https://github.com/hernanponcedeleon/Dat3M
#[derive(Debug)]
pub struct PetersonLock {
    /// local ID
    id: usize,
    /// CXL resident memory
    flags: [*mut Cacheline; MAX_ID],
    turn: *mut Cacheline,
}
impl CXLMutex for PetersonLock {
    fn init(base_ptr: *mut Cacheline, id: usize) -> Result<Self, Box<dyn std::error::Error>> {
        if id >= MAX_ID {
            return Err(ShmError::GenericError("id cant exceed MAX_ID".to_owned()).into());
        }

        let l = PetersonLock {
            id,
            turn: base_ptr,
            flags: [unsafe { base_ptr.offset(1) }, unsafe { base_ptr.offset(2) }],
        };

        cxl_write![(l.flags[l.id], 0), (l.turn, 0)];

        Ok(l)
    }
    fn lock(&self) {
        debug!(">> lock({:?})", self.id);
        let other_id: u64 = self.id as u64 ^ 1;

        cxl_write!((self.flags[self.id], 1), (self.turn, other_id));

        while cxl_read_cacheline(self.flags[other_id as usize]).d[0] == 1
            && cxl_read_cacheline(self.turn).d[0] == other_id
        {}
    }
    fn unlock(&self) {
        debug!(">> unlock({:?})", self.id);
        cxl_write!((self.flags[self.id], 0));
    }
}

/// All state is stored on CXL so its safe to send pointer around as long
/// as we dont remove the lock from the shared memory.
unsafe impl Send for PetersonLock {}
unsafe impl Sync for PetersonLock {}

impl TreesLock for PetersonLock {
    fn lock(&self) {
        CXLMutex::lock(self)
    }
    fn unlock(&self) {
        CXLMutex::unlock(self)
    }
}
