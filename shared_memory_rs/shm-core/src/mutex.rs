use crate::primitives::{CXLCacheline, cxl_read_b1, cxl_write_b1};

///CXLMutex is a mutex that guarantees mutual exclusion when used on CXL shared memory.
/// lock/unclock a blocking.
///
pub trait CXLMutex {
    /// By default all CXL shared memory locks will use consective cacheline starting from the given base_ptr
    fn init(base_ptr: *mut CXLCacheline, id: usize) -> impl CXLMutex;
    fn lock(&self);
    fn unlock(&self);
}

/// Implementations

static MAX_ID: usize = 2;

///
pub struct DekkersLock {
    ///
    id: usize,
    ///
    wants_to_enter: [*mut CXLCacheline; MAX_ID],
    turn: *mut CXLCacheline,
}
impl CXLMutex for DekkersLock {
    fn init(base_ptr: *mut CXLCacheline, id: usize) -> impl CXLMutex {
        if id >= MAX_ID {
            panic!("id cant exceed MAX_ID");
        }

        let l = DekkersLock {
            id: id,
            turn: base_ptr,
            wants_to_enter: [unsafe { base_ptr.offset(1) }, unsafe { base_ptr.offset(2) }],
        };

        cxl_write_b1(l.wants_to_enter[l.id], 0);

        cxl_write_b1(l.turn, 0);

        return l;
    }
    fn lock(&self) {
        let other_id: u64 = self.id as u64 ^ 1;

        cxl_write_b1(self.wants_to_enter[self.id], 1);

        while cxl_read_b1(self.wants_to_enter[other_id as usize]) != 0 {
            if cxl_read_b1(self.turn) == other_id {
                cxl_write_b1(self.wants_to_enter[self.id], 0);

                while cxl_read_b1(self.turn) == other_id {}

                cxl_write_b1(self.wants_to_enter[self.id], 1);
            }
        }
    }
    fn unlock(&self) {
        cxl_write_b1(self.wants_to_enter[self.id], 0);
        cxl_write_b1(self.turn, self.id as u64 ^ 1);
    }
}

///
pub struct PetersonLock {
    a_wants_to_enter: CXLCacheline,
    b_wants_to_enter: CXLCacheline,
    turn: CXLCacheline,
}
