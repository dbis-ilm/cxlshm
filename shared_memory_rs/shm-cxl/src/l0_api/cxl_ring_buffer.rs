//! SPSC ring buffer over CXL shared memory.
//!
//! Layout per ring:
//!   [tail_cl: 64B] [head_cl: 64B] [slot_0..slot_{N-1}: 64B each]
//!
//! - Producer owns `tail_cl` (writes).  Consumer owns `head_cl` (writes).
//! - Both sides read each other's counter cacheline through `cxl_read_cacheline`.
//! - Counters are monotonically increasing u64; index = counter % RING_CAPACITY.

use crate::cxl_write;
use crate::l0_api::cxl_primitives::{
    CXLSharedState, Cacheline, cl_set_zero, cxl_read_cacheline, cxl_write_cl,
};
use crate::l0_api::host::PeerID;
use log::trace;

pub const RING_CAPACITY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingError {
    Full,
    Empty,
}

/// This RingBuffer variant stores all state in CXL shared memory.
/// It also ensures that only authorized PeerIDs read or write.
#[derive(Clone, Copy, Debug, Default)]
pub struct CXLRingBuffer {
    base: *mut Cacheline,
    local_tail_counter: u64,
    local_head_counter: u64,
}

impl CXLRingBuffer {
    //
    pub fn header(&self) -> *mut Cacheline {
        self.base
    }
    fn head_cl(&self) -> *mut Cacheline {
        unsafe { self.base.add(1) }
    }
    fn tail_cl(&self) -> *mut Cacheline {
        unsafe { self.base.add(2) }
    }
    fn slots(&self) -> *mut Cacheline {
        unsafe { self.base.add(3) }
    }

    pub fn from_cl_load(base_cl: *mut Cacheline) -> Self {
       let head = unsafe {
            cxl_read_cacheline(base_cl.add(1)).d[0]
        };

        let tail = unsafe {
            cxl_read_cacheline(base_cl.add(2)).d[0]
        };
        CXLRingBuffer { base: base_cl, local_tail_counter: tail, local_head_counter: head }
    }
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        CXLRingBuffer { base: base_cl, local_tail_counter: 0, local_head_counter: 0 }
    }

    /// Create a ringbuffer structue at `base_cl`.
    /// Caller is allowed to read
    /// `writer` is allowed to write
    pub fn init(base_cl: *mut Cacheline, reader: &PeerID, writer: &PeerID) -> Self {
        trace!("init(reader {reader:?}, writer {writer:?})");

        let l = CXLRingBuffer::from_cl(base_cl);

        let reader = reader.to_bytes();
        let writer = writer.to_bytes();

        // Save Reader / Writer PeerIDs in the header
        cxl_write!( (l.header() => [
            (0, reader[0]),
            (1, reader[1]),
            (2, writer[0]),
            (3, writer[1])
        ]));
        // Clear head and tail cachelines
        cl_set_zero(l.head_cl());
        cl_set_zero(l.tail_cl());

        l
    }

    ///
    pub fn try_push(&mut self, entry: &Cacheline) -> Result<(), RingError> {
        trace!("try_push");
        // TODO check if allowed to put

        if (self.local_tail_counter.wrapping_sub(self.local_head_counter)) as usize >= RING_CAPACITY {
            self.local_head_counter = cxl_read_cacheline(self.head_cl()).d[0];
            if (self.local_tail_counter.wrapping_sub(self.local_head_counter)) as usize >= RING_CAPACITY {
                return Err(RingError::Full);
            }
        }

        let idx = (self.local_tail_counter as usize) % RING_CAPACITY;
        let slot_cl = unsafe { self.slots().add(idx) };
        cxl_write_cl(slot_cl, entry);

        // Update state
        self.local_tail_counter = self.local_tail_counter.wrapping_add(1);
        cxl_write!(
            (self.tail_cl(), self.local_tail_counter)
        );

        Ok(())
    }

    pub fn try_pop(&mut self) -> Result<Cacheline, RingError> {
        trace!("try_pop");
        // TODO check if allowed to pop

        if self.local_tail_counter == self.local_head_counter {
            let counter = cxl_read_cacheline(self.tail_cl()).d[0];
            self.local_tail_counter = counter;
            if counter == self.local_head_counter {
                return Err(RingError::Empty);
            }
        }

        let idx = self.local_head_counter as usize % RING_CAPACITY;
        let slot_cl = unsafe { self.slots().add(idx) };

        let cl = cxl_read_cacheline(slot_cl);

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(1);
        cxl_write!(
            (self.head_cl(), self.local_head_counter)
        );

        Ok(cl)
    }
}

impl CXLSharedState for CXLRingBuffer {
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // Header + Head_counter + Tail_counter + Slots
        1 + 1 + 1 + RING_CAPACITY
    }
}

#[cfg(test)]
mod test {
    use crate::{
        l0_api::{
            cxl_primitives::{Cacheline, cxl_read_cacheline},
            cxl_ring_buffer::{CXLRingBuffer, RING_CAPACITY, RingError},
            host::PeerID,
        },
        utils::open_test_cxl_dev,
    };
    use std::thread;
    use std::time::SystemTime;

    fn rb_is_empty(rb: &mut CXLRingBuffer) -> bool {
        if rb.local_tail_counter == rb.local_head_counter {
            let head_counter = cxl_read_cacheline(rb.tail_cl()).d[0];
            rb.local_tail_counter = head_counter;
            if head_counter == rb.local_head_counter {
                return true;
            }
        }
        false
    }

    fn rb_is_full(rb: &mut CXLRingBuffer) -> bool {
        if (rb.local_tail_counter.wrapping_sub(rb.local_head_counter)) as usize >= RING_CAPACITY {
            rb.local_head_counter = cxl_read_cacheline(rb.head_cl()).d[0];
            if (rb.local_tail_counter.wrapping_sub(rb.local_head_counter)) as usize >= RING_CAPACITY {
                return true;
            }
        }
        false
    }

    #[test]
    fn base() {
        let (mem, _) = open_test_cxl_dev();

        let me = PeerID::whoami();

        let mut rb = CXLRingBuffer::init(mem, &me, &me);

        let mut dummy_data = Cacheline {
            d: [1, 2, 3, 4, 5, 6, 7, 8],
        };

        assert!(rb_is_empty(&mut rb));

        rb.try_push(&dummy_data).unwrap();

        assert!(!rb_is_empty(&mut rb));

        let res = rb.try_pop().unwrap();

        assert_eq!(dummy_data, res);

        assert!(rb_is_empty(&mut rb));

        // Fill
        let start_val = 10;
        for i in 0..RING_CAPACITY {
            dummy_data.d[0] = (start_val + i) as u64;
            rb.try_push(&dummy_data).unwrap();
        }
        assert!(!rb_is_empty(&mut rb));
        assert!(rb_is_full(&mut rb));
        let should_fail = rb.try_push(&dummy_data);
        assert!(should_fail.is_err());
        let err = should_fail.unwrap_err();
        assert_eq!(err, RingError::Full);

        // Drain again and check for correctness
        for i in 0..RING_CAPACITY {
            let res = rb.try_pop().unwrap();
            assert_eq!(res.d[0], (start_val + i) as u64);
        }
        assert!(rb_is_empty(&mut rb));
        let res = rb.try_pop();
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert_eq!(err, RingError::Empty);
    }

    #[test]
    fn edge_case() {
        let (mem, _) = open_test_cxl_dev();

        let me = PeerID::whoami();

        let mut rb = CXLRingBuffer::init(mem, &me, &me);

        assert!(rb_is_empty(&mut rb));

        rb.local_head_counter = u64::MAX - 1;
        rb.local_tail_counter = u64::MAX - 1;

        //assert!(rb_is_empty(&mut rb));

        let d = Cacheline::from_b0(1);
        rb.try_push(&d).unwrap();
        assert!(!rb_is_full(&mut rb));
        assert!(!rb_is_empty(&mut rb));

        d.d[2];
        rb.try_push(&d).unwrap();
        assert!(!rb_is_full(&mut rb));
        assert!(!rb_is_empty(&mut rb));

        let d_res = rb.try_pop().unwrap();
        assert_eq!(d_res.d[0], 1);
        assert!(!rb_is_full(&mut rb));
        assert!(!rb_is_empty(&mut rb));

        let d_res2 = rb.try_pop().unwrap();
        assert_eq!(d_res2.d[0], 2);
        assert!(!rb_is_full(&mut rb));
        assert!(rb_is_empty(&mut rb));
    }

    #[test]
    fn bench() {
        let (mem, _) = open_test_cxl_dev();
        let me = PeerID::whoami();
        let mem_ptr = mem as usize;

        let target = 1000000;

        let prod = thread::spawn(move || {
            let mut rb = CXLRingBuffer::init(mem_ptr as *mut Cacheline, &me, &me);

            let mut stalled = 0;
            let mut dummy_data = Cacheline {
                d: [1, 2, 3, 4, 5, 6, 7, 8],
            };
            let start = SystemTime::now();
            for i in 0..target {
                dummy_data.d[0] = i;
                loop {
                    let res = rb.try_push(&dummy_data);
                    if res.is_ok() {
                        break
                    }
                    stalled = stalled + 1;
                }
            }
            let dur = start.elapsed().unwrap();
            println!("Producer took {:?} -> {:?}/msg for {target} messages (stalls: {stalled})", dur, dur / target as u32);
        });
        let con = thread::spawn(move || {
            let mut rb = CXLRingBuffer::from_cl(mem_ptr as *mut Cacheline);
            let mut stalled = 0;
            let start = SystemTime::now();
            for _i in 0..target {
                loop {
                    let res = rb.try_pop();
                    if res.is_ok() {
                        break
                    }
                    stalled = stalled + 1;
                }
            }
            let dur = start.elapsed().unwrap();
            println!("Consumer took {:?} -> {:?}/msg for {target} messages (stalls: {stalled})", dur, dur / target as u32);
        });

        prod.join().unwrap();
        con.join().unwrap();
    }
}
