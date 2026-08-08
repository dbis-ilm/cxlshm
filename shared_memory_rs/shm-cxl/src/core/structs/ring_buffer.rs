//! SPSC ring buffer over CXL shared memory.
//!
//! Layout per ring:
//!     [CL 0: Meta data]
//!     [CL 1: head_cl]
//!     [CL 2: tail_cl]
//!     [CL 4 - CL (Capacity * Slot size): Slots]
//!

use crate::core::utils::CACHELINE_SIZE;
use crate::core::{Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync, cxl_write_cl_flush};
use crate::cxl::{CXLSharedState, cxl_typed_from_cl_sync, cxl_typed_new_sync};
use crate::cxl_write_flush;
use allocator_api2::alloc::Allocator;
use log::{debug, trace};
use std::alloc::Layout;
use std::sync::Arc;

pub const DEFAULT_RING_CAPACITY: usize = 128;
pub const DEFAULT_SLOT_SIZE: usize = 1;

const CXLRB_CAP_IDX: usize = 6;
const CXLRB_SLOT_SIZE_IDX: usize = 7;

// TODO if i would be better at rust i could find out how i could use [u8] instead of this thing...
pub struct RBSlice {
    base_cl: *const u8,
    slice_len_bytes: usize,
}
impl RBSlice {
    pub fn from_slice(slice: &[u8]) -> Self {
        Self { base_cl: slice.as_ptr(), slice_len_bytes: slice.len() }
    }
    pub fn data_start(&self) -> *const u8 {
        unsafe { (self.base_cl.add(1)) as *const u8 }
    }
    pub fn len(&self) -> usize {
        self.slice_len_bytes
    }
    pub fn as_slice(&self) -> &[u8] {
        unsafe{
            std::slice::from_raw_parts(self.base_cl as *const u8, self.slice_len_bytes)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingError {
    Full,
    Empty,
}

/// This RingBuffer variant stores all state in CXL shared memory.
/// Once allocated its stays static.
#[derive(Debug)]
pub struct CXLRingBuffer {
    // Parameter
    slot_size: usize, // How many cachelines a single slot occupies
    capacity: usize,  // How many slots are available

    // Stats
    msg_counter: u64,

    // Shared state
    base_cl: *mut Cacheline,

    local_tail_counter: u64,
    local_head_counter: u64,
}

impl CXLRingBuffer {
    #[inline]
    fn head_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }
    #[inline]
    fn tail_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(2) }
    }
    #[inline]
    fn slots(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(3) }
    }
    #[inline]
    pub fn clear_sync(&self) {
        cl_set_zero_sync(self.head_cl());
        cl_set_zero_sync(self.tail_cl());
    }
    #[inline]
    fn idx_head(&self) -> usize {
        (self.local_head_counter as usize) % (self.capacity * self.slot_size)
    }
    #[inline]
    fn idx_tail(&self) -> usize {
        (self.local_tail_counter as usize) % (self.capacity * self.slot_size)
    }

    /// Create a ringbuffer structue allocating memory from `alloc`.
    /// Uses default parameter values.
    pub fn new_with_defaults(alloc: Arc<impl Allocator>) -> Self {
        debug!("CXLRingBuffer::new()");
        let mem_layout = Layout::from_size_align(
            CXLRingBuffer::required_cxl_shared_state_cachelines_static() * CACHELINE_SIZE,
            64,
        )
        .unwrap();
        let mem = alloc.allocate(mem_layout).unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        CXLRingBuffer::init_with_defaults(base_cl)
    }

    /// Create a ringbuffer structue allocating memory from `alloc`.
    pub fn new(
        alloc: Arc<impl Allocator>,
        capacity: Option<usize>,
        slot_size: Option<usize>,
    ) -> Self {
        debug!("CXLRingBuffer::new()");

        let mem_layout = Layout::from_size_align(
            3 + (capacity.unwrap_or(DEFAULT_RING_CAPACITY)
                * slot_size.unwrap_or(DEFAULT_SLOT_SIZE)),
            64,
        )
        .unwrap();
        let mem = alloc.allocate(mem_layout).unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        CXLRingBuffer::init(base_cl, capacity, slot_size)
    }

    /// Treat `base_cl` as the start of a CXLRingBuffer.
    /// Uses default parameters.
    pub fn init_with_defaults(base_cl: *mut Cacheline) -> Self {
        CXLRingBuffer::init(
            base_cl,
            Some(DEFAULT_RING_CAPACITY),
            Some(DEFAULT_SLOT_SIZE),
        )
    }

    /// Treat `base_cl` as the start of a CXLRingBuffer.
    /// `capacity` indicates how many slots are available
    /// `slot_size` indicates how many cachelines a single slot occupies
    pub fn init(
        base_cl: *mut Cacheline,
        capacity: Option<usize>,
        slot_size: Option<usize>,
    ) -> Self {
        debug!(
            "[{:#}] CXLRingBuffer::init(base_cl={base_cl:p}, cap={capacity:?}, slot_size={slot_size:?})",
            Cacheline::ptr_to_offset(base_cl)
        );
        let capacity = capacity.unwrap_or(DEFAULT_RING_CAPACITY);
        let slot_size = slot_size.unwrap_or(DEFAULT_SLOT_SIZE);
        cxl_typed_new_sync::<Self>(base_cl);
        cxl_write_flush!((base_cl => [(CXLRB_CAP_IDX, capacity),(CXLRB_SLOT_SIZE_IDX, slot_size)]));
        let rb = CXLRingBuffer {
            capacity,
            slot_size,
            base_cl,
            msg_counter: 0,
            local_tail_counter: 0,
            local_head_counter: 0,
        };
        rb.clear_sync();
        rb
    }

    /// Recreate a RingBuffer from its shared state.
    /// Increments the reference counter.
    pub fn from_cl_sync(base_cl: *mut Cacheline) -> Option<Self> {
        debug!(
            "[{:#}] CXLRingBuffer::from_cl(base_cl={base_cl:p})",
            Cacheline::ptr_to_offset(base_cl)
        );
        cxl_typed_from_cl_sync::<Self>(base_cl, |m| {
            let mut rb = CXLRingBuffer {
                capacity: m.d[CXLRB_CAP_IDX] as usize,
                slot_size: m.d[CXLRB_SLOT_SIZE_IDX] as usize,
                base_cl,
                msg_counter: 0,
                local_tail_counter: 0,
                local_head_counter: 0,
            };
            rb.local_head_counter = cxl_read_cacheline_sync(rb.head_cl()).d[0];
            rb.local_tail_counter = cxl_read_cacheline_sync(rb.tail_cl()).d[0];
            rb
        })
    }

    ///
    pub fn is_empty(&mut self) -> bool {
        if self.local_tail_counter == self.local_head_counter {
            let counter = cxl_read_cacheline_sync(self.tail_cl()).d[0];
            self.local_tail_counter = counter;
            if counter == self.local_head_counter {
                return true;
            }
        }
        false
    }

    ///
    pub fn is_full(&mut self) -> bool {
        if (self
            .local_tail_counter
            .wrapping_sub(self.local_head_counter)) as usize
            >= self.capacity
        {
            self.local_head_counter = cxl_read_cacheline_sync(self.head_cl()).d[0];
            if (self
                .local_tail_counter
                .wrapping_sub(self.local_head_counter)) as usize
                >= self.capacity
            {
                return true;
            }
        }
        false
    }

    ///
    pub fn try_push(&mut self, entry: &Cacheline) -> Result<(), RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_push()",
            Cacheline::ptr_to_offset(self.base_cl)
        );
        if self.is_full() {
            return Err(RingError::Full);
        }

        let tail_idx = self.idx_tail();
        let slot_cl = unsafe { self.slots().add(tail_idx) };
        cxl_write_cl_flush(slot_cl, entry);

        // Update state
        self.local_tail_counter = self.local_tail_counter.wrapping_add(1);
        cxl_write_flush!((self.tail_cl(), self.local_tail_counter));

        self.msg_counter = self.msg_counter.wrapping_add(1);

        Ok(())
    }

    ///
    pub fn try_pop(&mut self) -> Result<Cacheline, RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop()",
            Cacheline::ptr_to_offset(self.base_cl)
        );
        if self.is_empty() {
            return Err(RingError::Empty);
        }

        let head_idx = self.idx_head();
        let slot_cl = unsafe { self.slots().add(head_idx) };
        let cl = cxl_read_cacheline_sync(slot_cl);

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(1);
        cxl_write_flush!((self.head_cl(), self.local_head_counter));

        Ok(cl)
    }

    pub fn try_push_slice(&mut self, entry: RBSlice) -> Result<(), RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_push()",
            Cacheline::ptr_to_offset(self.base_cl)
        );
        if self.is_full() {
            return Err(RingError::Full);
        }

        let tail_idx = self.idx_tail();
        let slot_cl = unsafe { self.slots().add(tail_idx) };
        let mut meta = Cacheline::empty();
        meta.d[0] = 0x1010;
        meta.d[1] = entry.slice_len_bytes as u64;
        meta.d[2] = self.msg_counter;
        cxl_write_cl_flush(slot_cl, &meta);

        unsafe {
            std::ptr::copy(
                entry.base_cl as *mut u8,
                slot_cl.add(1) as *mut u8,
                entry.slice_len_bytes,
            )
        };

        // Update state
        self.local_tail_counter = self.local_tail_counter.wrapping_add(1);
        cxl_write_flush!((self.tail_cl(), self.local_tail_counter));

        Ok(())
    }

    pub fn try_pop_slice(&mut self) -> Result<RBSlice, RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop_slice()",
            Cacheline::ptr_to_offset(self.base_cl)
        );
        if self.is_empty() {
            return Err(RingError::Empty);
        }

        let head_idx = self.idx_head();
        let slot_cl = unsafe { self.slots().add(head_idx) };
        let cl = cxl_read_cacheline_sync(slot_cl);

        // First CL contains packet information
        let len = cl.d[1] as usize;

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(1);
        cxl_write_flush!((self.head_cl(), self.local_head_counter));

        Ok(RBSlice {
            base_cl: slot_cl as *const u8,
            slice_len_bytes: len,
        })
    }
}

impl CXLSharedState for CXLRingBuffer {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        // Header + Head_counter + Tail_counter + (Capacity * Slot size)
        1 + 1 + 1 + (DEFAULT_RING_CAPACITY * DEFAULT_SLOT_SIZE)
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        CXLRingBuffer::required_cxl_shared_state_cachelines_static()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        1 + 1 + 1 + (self.capacity * self.slot_size)
    }
    fn get_cxl_type_id() -> u64 {
        0x12120013
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::Cacheline;
    use crate::core::{allocator::os::OSAlloc, utils::set_global_offset};
    use crate::cxl_write_sync;
    use crate::utils::open_test_cxl_dev;
    use std::thread;
    use std::time::SystemTime;

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let os_alloc = OSAlloc::create();

        set_global_offset(0);

        let mut rb = CXLRingBuffer::new_with_defaults(Arc::new(os_alloc));

        let mut dummy_data = Cacheline {
            d: [1, 2, 3, 4, 5, 6, 7, 8],
        };

        assert!(rb.is_empty());

        rb.try_push(&dummy_data).unwrap();

        assert!(!rb.is_empty());

        let res = rb.try_pop().unwrap();

        assert_eq!(dummy_data, res);

        assert!(rb.is_empty());

        // Fill
        let start_val = 10;
        for i in 0..DEFAULT_RING_CAPACITY {
            dummy_data.d[0] = (start_val + i) as u64;
            rb.try_push(&dummy_data).unwrap();
        }
        assert!(!rb.is_empty());
        assert!(rb.is_full());
        let should_fail = rb.try_push(&dummy_data);
        assert!(should_fail.is_err());
        let err = should_fail.unwrap_err();
        assert_eq!(err, RingError::Full);

        // Drain again and check for correctness
        for i in 0..DEFAULT_RING_CAPACITY {
            let res = rb.try_pop().unwrap();
            assert_eq!(res.d[0], (start_val + i) as u64);
        }
        assert!(rb.is_empty());
        let res = rb.try_pop();
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert_eq!(err, RingError::Empty);
    }

    #[test]
    fn base_slice() {
        let _ = env_logger::try_init();

        let os_alloc = OSAlloc::create();

        set_global_offset(0);

        let mut rb = CXLRingBuffer::new(Arc::new(os_alloc), None, Some(1024));

        let entry_size_bytes = 10;
        let mut data = os_alloc
            .allocate(std::alloc::Layout::from_size_align(entry_size_bytes, 64).unwrap())
            .unwrap();
        let ptr: *mut u8 = unsafe { data.as_mut().as_mut_ptr().add(8) };
        for i in 0..entry_size_bytes {
            debug!("{i}");
            unsafe { *(ptr.add(i)) = i as u8 };
        }
        let entry = RBSlice {
            base_cl: ptr,
            slice_len_bytes: entry_size_bytes,
        };
        rb.try_push_slice(entry).unwrap();

        let res = rb.try_pop_slice().unwrap();
        assert!(res.slice_len_bytes == entry_size_bytes);
        let result = res.data_start();
        for i in 0..entry_size_bytes {
            let v = unsafe { *result.add(i) };
            debug!("{i} -> {v}");
            assert!(v == i as u8)
        }
    }

    #[test]
    fn cxl_base() {
        let (mem, _) = open_test_cxl_dev();

        let mut rb = CXLRingBuffer::init(mem, None, Some(2));

        let mut dummy_data = Cacheline {
            d: [1, 2, 3, 4, 5, 6, 7, 8],
        };

        assert!(rb.is_empty());

        rb.try_push(&dummy_data).unwrap();

        assert!(!rb.is_empty());

        let res = rb.try_pop().unwrap();

        assert_eq!(dummy_data, res);

        assert!(rb.is_empty());

        // Fill
        let start_val = 10;
        for i in 0..DEFAULT_RING_CAPACITY {
            dummy_data.d[0] = (start_val + i) as u64;
            rb.try_push(&dummy_data).unwrap();
        }
        assert!(!rb.is_empty());
        assert!(rb.is_full());
        let should_fail = rb.try_push(&dummy_data);
        assert!(should_fail.is_err());
        let err = should_fail.unwrap_err();
        assert_eq!(err, RingError::Full);

        // Drain again and check for correctness
        for i in 0..DEFAULT_RING_CAPACITY {
            let res = rb.try_pop().unwrap();
            assert_eq!(res.d[0], (start_val + i) as u64);
        }
        assert!(rb.is_empty());
        let res = rb.try_pop();
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert_eq!(err, RingError::Empty);
    }

    #[test]
    fn cxl_edge_case() {
        let (mem, _) = open_test_cxl_dev();

        let mut rb = CXLRingBuffer::init(mem, None, None);

        assert!(rb.is_empty());

        rb.local_head_counter = u64::MAX - 1;
        rb.local_tail_counter = u64::MAX - 1;
        cxl_write_sync!(
            (rb.head_cl(), rb.local_head_counter),
            (rb.tail_cl(), rb.local_tail_counter)
        );
        assert!(rb.is_empty());

        let mut d = Cacheline::from_b0(1);
        rb.try_push(&d).unwrap();
        println!("{rb:?} <- {d:?}");
        assert!(!rb.is_full());
        assert!(!rb.is_empty());

        d.d[0] = 2;
        rb.try_push(&d).unwrap();
        println!("{rb:?} <- {d:?}");
        assert!(!rb.is_full());
        assert!(!rb.is_empty());

        let d_res = rb.try_pop().unwrap();
        println!("{rb:?} -> {d_res:?}");
        assert_eq!(d_res.d[0], 1);
        assert!(!rb.is_full());
        assert!(!rb.is_empty());

        let d_res2 = rb.try_pop().unwrap();
        println!("{rb:?} -> {d_res2:?}");
        assert_eq!(d_res2.d[0], 2);
        assert!(!rb.is_full());
        assert!(rb.is_empty());

        let d_res3 = rb.try_pop();
        println!("{rb:?} -> {d_res3:?}");
        assert!(d_res3.is_err());
        assert!(!rb.is_full());
        assert!(rb.is_empty());
    }

    #[test]
    fn cxl_bench() {
        let (mem, _) = open_test_cxl_dev();
        let mem_ptr = mem as usize;

        let target = 1000000;

        let prod = thread::spawn(move || {
            let mut rb = CXLRingBuffer::init(mem_ptr as *mut Cacheline, None, None);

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
                        break;
                    }
                    stalled = stalled + 1;
                }
            }
            let dur = start.elapsed().unwrap();
            println!(
                "Producer took {:?} -> {:?}/msg for {target} messages (stalls: {stalled})",
                dur,
                dur / target as u32
            );
        });
        let con = thread::spawn(move || {
            let mut rb = CXLRingBuffer::from_cl_sync(mem_ptr as *mut Cacheline).unwrap();
            let mut stalled = 0;
            let start = SystemTime::now();
            for _i in 0..target {
                loop {
                    let res = rb.try_pop();
                    if res.is_ok() {
                        break;
                    }
                    stalled = stalled + 1;
                }
            }
            let dur = start.elapsed().unwrap();
            println!(
                "Consumer took {:?} -> {:?}/msg for {target} messages (stalls: {stalled})",
                dur,
                dur / target as u32
            );
        });

        prod.join().unwrap();
        con.join().unwrap();
    }
}
