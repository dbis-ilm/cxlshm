use crate::core::{
    Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync, cxl_write_cl_flush, invalidate,
    load_and_store_fence, prefetch_into_l0, range_invalidate, range_invalidate_sync, store_fence,
    stream_copy_u64,
};
use crate::cxl::Ctx;
use crate::cxl_obj::{CXLConstantSizedObject, CXLObject, cxl_obj_from_cl_sync, cxl_sized_obj_new};
use crate::cxl_write_flush;
use log::{debug, trace};
use std::alloc::{Allocator, Layout};
use std::slice;
use std::sync::Arc;

// ------------------------------------------------------
// CXLRBParams
// ------------------------------------------------------

pub const DEFAULT_RING_CAPACITY: usize = 128;
pub const DEFAULT_SLOT_SIZE: usize = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CXLRBParams {
    pub capacity: usize,     // How many slots are available
    pub slot_size_cl: usize, // How many cachelines a single slot occupies
}

impl CXLRBParams {
    pub fn default() -> Self {
        CXLRBParams {
            capacity: DEFAULT_RING_CAPACITY,
            slot_size_cl: DEFAULT_SLOT_SIZE,
        }
    }
    pub fn with_slot_size_cl(mut self, slot_size_cl: usize) -> Self {
        self.slot_size_cl = slot_size_cl;
        self
    }
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity;
        self
    }
}

// ------------------------------------------------------
// CXLRingBuffer
// ------------------------------------------------------

// TODO if i would be better at rust i could find out how i could use [u8] instead of this thing...
pub struct RBSlice {
    ptr: *const u8,
    len: usize,
}
impl RBSlice {
    pub fn from_slice(slice: &[u8]) -> Self {
        Self {
            ptr: slice.as_ptr(),
            len: slice.len(),
        }
    }
    pub fn ptr(&self) -> *const u8 {
        self.ptr
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) }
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
    // Stats
    msg_counter: u64,

    // Shared state
    base_cl: *mut Cacheline,

    local_tail_counter: u64,
    local_head_counter: u64,

    internal_state: u32,

    pub ctx: Ctx,
}

impl CXLConstantSizedObject for CXLRingBuffer {
    fn required_cachelines(ctx: &Ctx) -> usize {
        // Meta + Head_idx + Tail_idx + (capacity * slot size)
        3 + (ctx.config.com.ipc_opts.rb_opts.capacity
            * ctx.config.com.ipc_opts.rb_opts.slot_size_cl)
    }
}

impl CXLRingBuffer {
    const RB_PKT_MAGIC: u64 = 0x1010;

    #[inline]
    fn options(&self) -> CXLRBParams {
        self.ctx.config.com.ipc_opts.rb_opts
    }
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
        (self.local_head_counter as usize) % self.options().capacity
    }
    #[inline]
    fn idx_tail(&self) -> usize {
        (self.local_tail_counter as usize) % self.options().capacity
    }

    /// Create a ringbuffer structue allocating memory from `alloc`.
    pub fn new(alloc: Arc<impl Allocator>, ctx: &Ctx) -> Self {
        let rb_options = ctx.config.com.ipc_opts.rb_opts;
        debug!("CXLRingBuffer::new(params={:?})", rb_options);

        let mem_layout = Layout::from_size_align(Self::required_bytes(&ctx), 64).unwrap();
        let mem = alloc.allocate(mem_layout).unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        Self::init(base_cl, ctx)
    }

    /// Treat `base_cl` as the start of a CXLRingBuffer.
    /// `capacity` indicates how many slots are available
    /// `slot_size` indicates how many cachelines a single slot occupies
    pub fn init(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        let rb_options = ctx.config.com.ipc_opts.rb_opts;
        debug!(
            "[{:#}] CXLRingBuffer::init(base_cl={base_cl:p}, params={:?})",
            ctx.cl_to_offset(base_cl),
            rb_options,
        );
        cxl_sized_obj_new::<Self>(base_cl, &ctx);
        let rb = CXLRingBuffer {
            base_cl,
            msg_counter: 0,
            local_tail_counter: 0,
            local_head_counter: 0,
            ctx: ctx.clone(),
            internal_state: 0,
        };
        rb.clear_sync();
        rb
    }

    /// Recreate a RingBuffer from its shared state.
    /// Increments the reference counter.
    pub fn from_cl(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        debug!(
            "[{:#}] CXLRingBuffer::from_cl_sync(base_cl={base_cl:p})",
            ctx.cl_to_offset(base_cl),
        );
        cxl_obj_from_cl_sync(base_cl, |_m, _next_cl| {
            let mut rb = CXLRingBuffer {
                base_cl,
                msg_counter: 0,
                local_tail_counter: 0,
                local_head_counter: 0,
                ctx: ctx.clone(),
                internal_state: 0,
            };
            rb.local_head_counter = cxl_read_cacheline_sync(rb.head_cl()).d[0];
            rb.local_tail_counter = cxl_read_cacheline_sync(rb.tail_cl()).d[0];
            rb
        })
    }

    /// Check local state first, then reads from remote state to be sure that its really empty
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

    /// Check local state first, then reads from remote state to be sure that its really full
    pub fn is_full(&mut self) -> bool {
        if (self
            .local_tail_counter
            .wrapping_sub(self.local_head_counter)) as usize
            >= self.options().capacity
        {
            self.local_head_counter = cxl_read_cacheline_sync(self.head_cl()).d[0];
            if (self
                .local_tail_counter
                .wrapping_sub(self.local_head_counter)) as usize
                >= self.options().capacity
            {
                return true;
            }
        }
        false
    }

    /// Add an element into the buffer if there is an empty slot
    pub fn try_push(&mut self, entry: &Cacheline) -> Result<(), RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_push() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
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

    /// Retrieve an element from the buffer if not empty
    pub fn try_pop(&mut self) -> Result<Cacheline, RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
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

    /// EXPERIMENTAL
    /// Returns all available messages as a single slice.
    /// Race conditions will happen when writes are still faster
    /// TODO this function doesnt handle wrapping at all! Neither the invalidate nor the slice are correct.
    pub fn try_pop_all(&mut self) -> Result<&[Cacheline], RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop_all() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
        );

        if self.is_empty() {
            return Err(RingError::Empty);
        }

        // Assemble slice
        let start_slot_cl = unsafe { self.slots().add(self.idx_head()) };
        let cap = self.options().capacity;
        let head_idx = self.idx_head();
        let elems = self
            .local_tail_counter
            .wrapping_sub(self.local_head_counter) as usize;
        range_invalidate_sync(start_slot_cl, elems);

        assert!(head_idx + elems <= cap, "wraps not correctly supported");

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(elems as u64);
        cxl_write_flush!((self.head_cl(), self.local_head_counter));

        // This could lead to race conditions for sure but avoids copies...
        let s = unsafe { slice::from_raw_parts(start_slot_cl, elems) };

        Ok(s)
    }

    /// Experimental
    /// A different version that goes through an internal state machine instead of doing a blocking read
    /// Upon reaching pop state copies the available data
    pub fn try_pop_all_with_state_machine(&mut self) -> Option<Result<Vec<Cacheline>, RingError>> {
        match self.internal_state {
            // State 1 - issue invalidate
            0 => {
                invalidate(self.tail_cl());
                self.internal_state = 1;
            }
            // State 2 - mfence and prefetch
            1 => {
                load_and_store_fence();
                prefetch_into_l0(self.tail_cl());
                self.internal_state = 2;
            }
            // State 3 - Check
            _ => {
                self.internal_state = 0;
                // Empty check
                if (unsafe { *self.tail_cl() }).d[0] == self.local_head_counter {
                    return Some(Err(RingError::Empty));
                }

                let start_slot_cl = unsafe { self.slots().add(self.idx_head()) };
                let elems = self
                    .local_tail_counter
                    .wrapping_sub(self.local_head_counter) as usize;
                range_invalidate(start_slot_cl, elems);

                let mut res = vec![];
                for i in 0..elems {
                    res.push(unsafe { *(start_slot_cl.add(i)) });
                }

                // Update state
                self.local_head_counter = self.local_head_counter.wrapping_add(elems as u64);
                cxl_write_flush!((self.head_cl(), self.local_head_counter));

                load_and_store_fence();

                return Some(Ok(res));
            }
        }
        None
    }

    // -- slice API

    /// Push a slice of size up to `params.slot_size_cl` into the rb if able
    pub fn try_push_slice(&mut self, entry: RBSlice) -> Result<(), RingError> {
        assert!(64 + entry.len() <= self.options().slot_size_cl * 64);
        trace!(
            "[{:#}] CXLRingBuffer::try_push_slice() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
        );
        if self.is_full() {
            return Err(RingError::Full);
        }

        let tail_idx = self.idx_tail() * self.options().slot_size_cl;
        let slot_cl = unsafe { self.slots().add(tail_idx) };
        let dst_data_ptr = unsafe { slot_cl.add(1) };

        // Data: non-temporal, no RFO, no clwb needed
        unsafe {
            stream_copy_u64(
                dst_data_ptr as *mut u64,
                entry.ptr as *const u64,
                entry.len.div_ceil(8),
            );
        }

        // Meta: non-temporal too
        let mut meta = Cacheline::empty();
        meta.d[0] = CXLRingBuffer::RB_PKT_MAGIC;
        meta.d[1] = entry.len as u64;
        meta.d[2] = self.msg_counter;
        unsafe {
            stream_copy_u64(slot_cl as *mut u64, meta.d.as_ptr(), 8);
        }
        store_fence();

        // Update state
        self.local_tail_counter = self.local_tail_counter.wrapping_add(1);
        cxl_write_flush!((self.tail_cl(), self.local_tail_counter));

        Ok(())
    }

    /// Pop a slice of size up to `params.slot_size_cl` from the rb if able
    pub fn try_pop_slice(&mut self) -> Result<RBSlice, RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop_slice() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
        );
        if self.is_empty() {
            return Err(RingError::Empty);
        }

        let head_idx = self.idx_head() * self.options().slot_size_cl;
        let slot_cl = unsafe { self.slots().add(head_idx) };
        let cl = cxl_read_cacheline_sync(slot_cl);
        if cl.d[0] != CXLRingBuffer::RB_PKT_MAGIC {
            panic!("Something went wrong. Packet header is broken");
        }
        // First CL contains packet information
        let len = cl.d[1] as usize;

        let data_cl = unsafe { slot_cl.add(1) };

        range_invalidate_sync(data_cl, len.div_ceil(64));

        let entry = RBSlice {
            ptr: data_cl as *const u8,
            len,
        };

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(1);
        cxl_write_flush!((self.head_cl(), self.local_head_counter));

        Ok(entry)
    }

    /// Pop a slice of size up to `params.slot_size_cl` from the rb if able
    pub fn try_pop_all_slice(&mut self) -> Result<Vec<RBSlice>, RingError> {
        trace!(
            "[{:#}] CXLRingBuffer::try_pop_all_slice() -> head: {}, tail: {}, msgs: {}",
            self.ctx.cl_to_offset(self.base_cl),
            self.local_head_counter,
            self.local_tail_counter,
            self.msg_counter,
        );
        if self.is_empty() {
            return Err(RingError::Empty);
        }

        let elems = self
            .local_tail_counter
            .wrapping_sub(self.local_head_counter) as usize;
        let mut v = Vec::with_capacity(elems);

        for i in 0..elems {
            let head_idx =
                ((self.idx_head() + i) % self.options().capacity) * self.options().slot_size_cl;
            let slot_cl = unsafe { self.slots().add(head_idx) };
            let cl = cxl_read_cacheline_sync(slot_cl);
            if cl.d[0] != CXLRingBuffer::RB_PKT_MAGIC {
                panic!("Something went wrong. Packet header is broken");
            }
            // First CL contains packet information
            let len = cl.d[1] as usize;

            let data_cl = unsafe { slot_cl.add(1) };

            range_invalidate_sync(data_cl, len.div_ceil(64));

            v.push(RBSlice {
                ptr: data_cl as *const u8,
                len,
            });
        }

        // Update state
        self.local_head_counter = self.local_head_counter.wrapping_add(elems as u64);
        cxl_write_flush!((self.head_cl(), self.local_head_counter));

        Ok(v)
    }
}

impl CXLObject for CXLRingBuffer {
    fn obj_type_id() -> u64 {
        0x12120013
    }

    fn base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::allocator::os::OSAlloc;
    use crate::com::ComOptions;
    use crate::com::ipc::CXLIpcOptions;
    use crate::core::Cacheline;
    use crate::cxl_shm::SharedMemSegmentOptions;
    use crate::cxl_write_sync;
    use crate::utils::open_test_cxl_dev;
    use crate::utils::test::{new_ctx_leader, new_ctx_with_default_options_for_leader};
    use std::alloc::Allocator;
    use std::sync::Arc;
    use std::thread;
    use std::time::SystemTime;

    // Small helper
    fn make_base_rb(capacity: usize, slot_size_cl: usize) -> CXLRingBuffer {
        let os_alloc = OSAlloc::create();
        let opts = SharedMemSegmentOptions::default()
            .with_hosts(1)
            .with_com_opts(
                ComOptions::default().with_ipc_options(
                    CXLIpcOptions::default().with_ringbuffer_options(
                        CXLRBParams::default()
                            .with_capacity(capacity)
                            .with_slot_size_cl(slot_size_cl),
                    ),
                ),
            );
        let ctx = new_ctx_leader(opts);
        CXLRingBuffer::new(Arc::new(os_alloc), &ctx)
    }

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let os_alloc = OSAlloc::create();

        let ctx = new_ctx_with_default_options_for_leader(1);
        let mut rb = CXLRingBuffer::new(Arc::new(os_alloc), &ctx);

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
        let mut rb = make_base_rb(16, 1024);

        let os_alloc = OSAlloc::create();
        let entry_size_bytes = 65;
        let mut data = os_alloc
            .allocate(std::alloc::Layout::from_size_align(entry_size_bytes, 64).unwrap())
            .unwrap();
        let ptr: *mut u8 = unsafe { data.as_mut().as_mut_ptr().add(8) };
        for i in 0..entry_size_bytes {
            unsafe { *(ptr.add(i)) = i as u8 };
        }
        let entry = RBSlice {
            ptr,
            len: entry_size_bytes,
        };
        rb.try_push_slice(entry).unwrap();

        let res = rb.try_pop_slice().unwrap();
        assert!(res.len == entry_size_bytes);
        let result = res.ptr();
        for i in 0..entry_size_bytes {
            let v = unsafe { *result.add(i) };
            assert!(v == i as u8)
        }

        let icmp_vec = vec![
            45, 00, 00, 54, 0x3D, 97, 40, 00, 40, 01, 0xE9, 0x0F, 0x0A, 00, 00, 00, 0x0A, 00, 00,
            03, 08, 00, 53, 0xF8, 27, 0xCD, 00, 04, 33, 0xBE, 77, 0x6A, 00, 00, 00, 00, 03, 0x3B,
            0x0F, 00, 00, 00, 00, 00, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 0x1A, 0x1B, 0x1C,
            0x1D, 0x1E, 0x1F, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E,
            0x2F, 30, 31, 32, 33, 34, 35, 36, 37,
        ];
        let icmp_slice = icmp_vec.as_slice();

        for _i in 0..2 {
            let entry2 = RBSlice::from_slice(icmp_slice);
            rb.try_push_slice(entry2).unwrap();

            let res = rb.try_pop_slice().unwrap();
            let icmp_msg_slice = res.as_slice();

            assert!(icmp_msg_slice.eq(icmp_msg_slice));
        }
    }

    #[test]
    fn base_pop_all() {
        let _ = env_logger::try_init();

        let cap = 4;
        let mut rb = make_base_rb(cap, 1);

        rb.try_push(&Cacheline::from_b0(1)).unwrap();
        rb.try_push(&Cacheline::from_b0(2)).unwrap();

        let element_slice = rb.try_pop_all().unwrap();
        assert!(element_slice.len() == 2);

        assert!(element_slice[0].d[0] == 1);
        assert!(element_slice[1].d[0] == 2);
    }

    #[test]
    fn base_pop_all_state() {
        let _ = env_logger::try_init();

        let cap = 4;
        let mut rb = make_base_rb(cap, 1);

        rb.try_push(&Cacheline::from_b0(1)).unwrap();
        rb.try_push(&Cacheline::from_b0(2)).unwrap();
        rb.try_push(&Cacheline::from_b0(3)).unwrap();

        let s0 = rb.try_pop_all_with_state_machine();
        assert!(s0 == None);
        let s1 = rb.try_pop_all_with_state_machine();
        assert!(s1 == None);
        let element_slice = rb.try_pop_all_with_state_machine().unwrap().unwrap();
        assert!(element_slice.len() == 3);

        assert!(element_slice[0].d[0] == 1);
        assert!(element_slice[1].d[0] == 2);
        assert!(element_slice[2].d[0] == 3);

        let s0_again = rb.try_pop_all_with_state_machine();
        assert!(s0_again == None);
    }

    #[test]
    fn base_pop_all_wraparound() {
        let _ = env_logger::try_init();
        let cap = 4;
        let mut rb = make_base_rb(cap, 1);

        for i in 0..cap {
            rb.try_push(&Cacheline::from_b0(i as u64)).unwrap();
        }
        for _ in 0..cap {
            rb.try_pop().unwrap();
        }
        assert!(rb.is_empty());

        // Now force a wrap
        for i in 0..3 {
            rb.try_push(&Cacheline::from_b0((i + 10) as u64)).unwrap();
        }
        let slice = rb.try_pop_all().unwrap();
        assert_eq!(
            slice.len(),
            3,
            "pop_all should return 3 elements after wrap"
        );
        assert_eq!(slice[0].d[0], 10);
        assert_eq!(slice[1].d[0], 11);
        assert_eq!(slice[2].d[0], 12);
        assert!(rb.is_empty());
    }

    #[test]
    fn base_pop_all_slice_wraparound() {
        let _ = env_logger::try_init();
        let cap = 4;
        let slot_size_cl = 64;
        let mut rb = make_base_rb(cap, slot_size_cl);

        let buf = vec![0xAAu8; 32];
        for _ in 0..cap {
            rb.try_push_slice(RBSlice::from_slice(&buf)).unwrap();
        }
        for _ in 0..cap {
            rb.try_pop_slice().unwrap();
        }
        assert!(
            rb.is_empty(),
            "Should be empty when all entries have been popped off"
        );

        // force wrap
        for i in 0..3 {
            let b = vec![i as u8; 32];
            rb.try_push_slice(RBSlice::from_slice(&b)).unwrap();
        }
        let slices = rb.try_pop_all_slice().unwrap();
        assert_eq!(slices.len(), 3, "pop_all_slice should return 3 after wrap");
        for (i, s) in slices.iter().enumerate() {
            assert_eq!(s.len, 32, "invalid len");
            assert_eq!(s.as_slice()[0], i as u8, "invalid index value");
        }
        assert!(
            rb.is_empty(),
            "Should be empty when all entries have been popped off again"
        );
    }

    #[test]
    fn base_pop_all_state_machine_wraparound() {
        let _ = env_logger::try_init();
        let cap = 4;
        let mut rb = make_base_rb(cap, 1);

        for i in 0..cap {
            rb.try_push(&Cacheline::from_b0(i as u64)).unwrap();
        }
        for _ in 0..cap {
            rb.try_pop().unwrap();
        }
        assert!(rb.is_empty());

        // force wrap
        for i in 0..3 {
            rb.try_push(&Cacheline::from_b0((i + 20) as u64)).unwrap();
        }
        // State machine needs 3 calls: invalidate, fence, read
        let _ = rb.try_pop_all_with_state_machine(); // state 0 -> 1
        let _ = rb.try_pop_all_with_state_machine(); // state 1 -> 2
        let res = rb.try_pop_all_with_state_machine().unwrap().unwrap(); // state 2 -> result
        assert_eq!(res.len(), 3, "state machine should return 3 after wrap");
        assert_eq!(res[0].d[0], 20);
        assert_eq!(res[1].d[0], 21);
        assert_eq!(res[2].d[0], 22);
        assert!(rb.is_empty());
    }

    #[test]
    fn base_pop_all_partial_drain_refill() {
        let _ = env_logger::try_init();
        let cap = 8;
        let mut rb = make_base_rb(cap, 1);

        // Push 5, pop 2, push 3 more, pop_all
        for i in 0..5 {
            rb.try_push(&Cacheline::from_b0(i as u64)).unwrap();
        }
        rb.try_pop().unwrap();
        rb.try_pop().unwrap();
        for i in 0..3 {
            rb.try_push(&Cacheline::from_b0((i + 5) as u64)).unwrap();
        }
        // Now head=2, tail=8 (wrapped to 0 mod 8). Available = 6.
        let slice = rb.try_pop_all().unwrap();
        assert_eq!(
            slice.len(),
            6,
            "pop_all should return 6 after partial drain"
        );
        for i in 0..6 {
            assert_eq!(slice[i].d[0], (i + 2) as u64);
        }
        assert!(rb.is_empty());
    }

    #[test]
    fn base_pop_all_slice_partial_drain_refill() {
        let _ = env_logger::try_init();
        let cap = 8;
        let slot_size_cl = 64;
        let mut rb = make_base_rb(cap, slot_size_cl);

        // Push 5, pop 2, push 3 more, pop_all_slice
        let _buf = vec![0xAAu8; 32];
        for i in 0..5 {
            let b = vec![i as u8; 32];
            rb.try_push_slice(RBSlice::from_slice(&b)).unwrap();
        }
        rb.try_pop_slice().unwrap();
        rb.try_pop_slice().unwrap();
        for i in 0..3 {
            let b = vec![(i + 5) as u8; 32];
            rb.try_push_slice(RBSlice::from_slice(&b)).unwrap();
        }
        // head=2, tail=8 (wrapped to 0 mod 8). Available = 6.
        let slices = rb.try_pop_all_slice().unwrap();
        assert_eq!(
            slices.len(),
            6,
            "pop_all_slice should return 6 after partial drain"
        );
        for (i, s) in slices.iter().enumerate() {
            assert_eq!(s.as_slice()[0], (i + 2) as u8, "invalid index value");
        }
        assert!(rb.is_empty());
    }

    #[test]
    fn base_pop_all_state_machine_partial_drain_refill() {
        let _ = env_logger::try_init();
        let cap = 8;
        let mut rb = make_base_rb(cap, 1);

        // Push 5, pop 2, push 3 more, pop_all via state machine
        for i in 0..5 {
            rb.try_push(&Cacheline::from_b0(i as u64)).unwrap();
        }
        rb.try_pop().unwrap();
        rb.try_pop().unwrap();
        for i in 0..3 {
            rb.try_push(&Cacheline::from_b0((i + 5) as u64)).unwrap();
        }
        // head=2, tail=8 (wrapped to 0 mod 8). Available = 6.
        let _ = rb.try_pop_all_with_state_machine(); // state 0 -> 1
        let _ = rb.try_pop_all_with_state_machine(); // state 1 -> 2
        let res = rb.try_pop_all_with_state_machine().unwrap().unwrap(); // state 2 -> result
        assert_eq!(
            res.len(),
            6,
            "state machine should return 6 after partial drain"
        );
        for i in 0..6 {
            assert_eq!(res[i].d[0], (i + 2) as u64);
        }
        assert!(rb.is_empty());
    }

    //####################
    // --- CXL tests
    //####################

    #[test]
    fn cxl_base() {
        let (mem, _) = open_test_cxl_dev();

        let ctx = new_ctx_with_default_options_for_leader(1);
        let mut rb = CXLRingBuffer::init(mem, &ctx);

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

        let ctx = new_ctx_with_default_options_for_leader(1);
        let mut rb = CXLRingBuffer::init(mem, &ctx);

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
            let ctx = new_ctx_with_default_options_for_leader(1);
            let mut rb = CXLRingBuffer::init(mem_ptr as *mut Cacheline, &ctx);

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
            let ctx = new_ctx_with_default_options_for_leader(1);
            let mut rb = CXLRingBuffer::from_cl(mem_ptr as *mut Cacheline, &ctx);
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
