//! SPSC ring buffer over CXL shared memory.
//!
//! Layout per ring:
//!   [tail_cl: 64B] [head_cl: 64B] [slot_0..slot_{N-1}: 64B each]
//!
//! - Producer owns `tail_cl` (writes).  Consumer owns `head_cl` (writes).
//! - Both sides read each other's counter cacheline through `cxl_read_cacheline`.
//! - Counters are monotonically increasing u64; index = counter % RING_CAPACITY.

use crate::cxl_write;
use crate::l0_api::primitives::{Cacheline, cxl_read_cacheline};
use std::mem::transmute;

pub const RING_CAPACITY: usize = 16;
pub const RING_SLOT_BYTES: usize = 64;
pub const RING_HEADER_CACHELINES: usize = 2;
pub const RING_TOTAL_BYTES: usize =
    (RING_HEADER_CACHELINES + RING_CAPACITY) * RING_SLOT_BYTES;

    
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingError {
    Full,
    Empty,
}

/// Pure laypout helper - not used directly by senders/receivers,
/// just resolves the three pointers given the ring base
struct RingLayout {
    tail_cl: *mut Cacheline,
    head_cl: *mut Cacheline,
    slots: *mut Cacheline,
}

impl RingLayout {
    unsafe fn at(base_cl: *mut Cacheline) -> Self {
        unsafe {
            RingLayout {
                tail_cl: base_cl,
                head_cl: base_cl.add(1),
                slots: base_cl.add(RING_HEADER_CACHELINES),
            }
        }
    }
    /// Zero head & tail cachelines. Call this exactly ONCE before any party uses the ring.
    unsafe fn init(base_cl: *mut Cacheline) {
        let l = unsafe { RingLayout::at(base_cl) };
        cxl_write!((l.tail_cl, 0u64), (l.head_cl, 0u64));
    }
}

/// Producer
pub struct RingWriter {
    layout: RingLayout,
    cached_head: u64,     /// Locally cached head; refreshed lazily when ring appears full.
    tail: u64,
}

unsafe impl Send for RingWriter {}

impl RingWriter {
    /// `init=true` zeroes the header cachelines (one party only).
    pub unsafe fn open(base_cl: *mut Cacheline, init: bool) -> Self {
        if init {
            unsafe {RingLayout::init(base_cl);}
        }
        let layout = unsafe { RingLayout::at(base_cl) };
        let tail = cxl_read_cacheline(layout.tail_cl).d[0];
        let head = cxl_read_cacheline(layout.head_cl).d[0];
        RingWriter { layout, cached_head: head, tail}
    }

    pub fn try_push(&mut self, entry: &[u8; RING_SLOT_BYTES]) -> Result<(), RingError> {
        if self.tail.wrapping_sub(self.cached_head) >= RING_CAPACITY as u64 {
            // Refresh cached head from CXL once.
            self.cached_head = cxl_read_cacheline(self.layout.head_cl).d[0];
            if self.tail.wrapping_sub(self.cached_head) >= RING_CAPACITY as u64 {
                return Err(RingError::Full);
            }
        }
        // Write the 64B entry into the slot via cxl_write! (8 u64 fields + flush + fence).
        let idx = (self.tail as usize) % RING_CAPACITY;
        let slot = unsafe { self.layout.slots.add(idx) };
        let cl: Cacheline = unsafe { transmute(*entry) };
        cxl_write!((slot => [
            (0, cl.d[0]), (1, cl.d[1]), (2, cl.d[2]), (3, cl.d[3]),
            (4, cl.d[4]), (5, cl.d[5]), (6, cl.d[6]), (7, cl.d[7])
        ]));

     
        self.tail = self.tail.wrapping_add(1);
        cxl_write!((self.layout.tail_cl, self.tail));
        Ok(())
    }
}

/// Consumer
pub struct RingReader {
    layout: RingLayout,
    cached_tail: u64,     /// Locally cached tail; refreshed when reader sees empty.
    head: u64,
}

unsafe impl Send for RingReader {}

impl RingReader {
    pub unsafe fn open(base_cl: *mut Cacheline, init: bool) ->Self {
        if init {
            unsafe { RingLayout::init(base_cl); }
        }
        let layout = unsafe { RingLayout::at(base_cl) };
        let head = cxl_read_cacheline(layout.head_cl).d[0];
        let tail = cxl_read_cacheline(layout.tail_cl).d[0];
        RingReader { layout, cached_tail: tail, head}
    }

    pub fn try_pop(&mut self) -> Result<[u8; RING_SLOT_BYTES], RingError> {
        if self.head == self.cached_tail {
            self.cached_tail = cxl_read_cacheline(self.layout.tail_cl).d[0];
            if self.head == self.cached_tail {
                return Err(RingError::Empty);
            }
        }
        let idx = (self.head as usize) % RING_CAPACITY;
        let slot = unsafe { self.layout.slots.add(idx) };
        let cl = cxl_read_cacheline(slot);
        let entry: [u8; 64] = unsafe { transmute(cl) };
        self.head = self.head.wrapping_add(1);
        cxl_write!((self.layout.head_cl, self.head));
        Ok(entry)
    }

    pub fn is_empty(&mut self) -> bool {
        if self.head == self.cached_tail {
            self.cached_tail = cxl_read_cacheline(self.layout.tail_cl).d[0];
        }
        self.head == self.cached_tail
    }
}
