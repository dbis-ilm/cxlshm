use crate::core::{Cacheline, cxl_read_cacheline_sync, range_invalidate};
use crate::cxl::{
    CXLSharedState, cxl_typed_drop_guard, cxl_typed_from_cl_sync, cxl_typed_new_sync,
};
use crate::cxl_write_sync;
use allocator_api2::alloc::Allocator;
use log::trace;
use std::alloc::Layout;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::Arc;

/// A CXL shared memory native Vector implementation.
/// Once created this can be shared with any other host.
/// If a grow is called the metaData Cacheline stays in place and just the backing memory gets transfered if required.
///
/// CXL State data:
///------------------------------------------------------------------
/// | MetaData (marker, len, cap, cl_start*)                        |
/// -----------------------------------------------------------------
///
/// *cl_start:
/// -----------------------------------------------------------------
/// | T ...                                                         |
/// -----------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct CXLVector<T, A>
where
    A: Allocator,
    T: Sized,
{
    // Local
    alloc: Arc<A>,

    // Holds all required values
    // 0 -> Valid Marker
    // 1 -> Len
    // 2 -> Cap
    // 3 -> Cacheline pointer where the actual data lives
    meta_cache: Option<Cacheline>,

    // Pointer to the immovable CXL memory shared state
    base_cl: *mut Cacheline,

    // T is needed to determine width of a single Element
    _t: PhantomData<T>,
}

unsafe impl<T: Send, A: Allocator> Send for CXLVector<T, A> {}
unsafe impl<T: Sync, A: Allocator> Sync for CXLVector<T, A> {}

// Custom meta fields
const VEC_LEN_IDX: usize = 5;
const VEC_CAP_IDX: usize = 6;
const VEC_CL_START_IDX: usize = 7;

impl<T, A> CXLVector<T, A>
where
    A: Allocator,
    T: Sized,
{
    /// Used to calculate the offset to this struct in shared memory
    #[inline]
    pub fn get_base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
    #[inline]
    pub fn load_metadata_sync(&mut self) {
        self.meta_cache = Some(cxl_read_cacheline_sync(self.get_base_cl()))
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.meta_cache.unwrap().d[VEC_LEN_IDX] as usize
    }
    #[inline]
    pub fn cap(&self) -> usize {
        self.meta_cache.unwrap().d[VEC_CAP_IDX] as usize
    }
    #[inline]
    pub fn get_data_start(&self) -> *mut T {
        self.meta_cache.unwrap().d[VEC_CL_START_IDX] as *mut T
    }

    /// `default_capacity` space that is allocated by default for this CXLVector instance.
    /// `alloc` is the Allocator to use.
    pub fn new_with_capacity(default_capacity: usize, alloc: Arc<A>) -> Self {
        // Allocate backing memory
        let mem = alloc
            .allocate(Layout::from_size_align(default_capacity * size_of::<T>(), 64).unwrap())
            .unwrap();
        // Write meta data cacheline
        let base_cl = mem.as_ptr() as *mut Cacheline;
        let alloc_size = mem.len();

        cxl_typed_new_sync::<Self>(base_cl, || {
            cxl_write_sync!((base_cl => [
                (VEC_LEN_IDX, 0),
                (VEC_CAP_IDX, alloc_size),
                (VEC_CL_START_IDX, base_cl)
            ]));
            CXLVector {
                base_cl,
                alloc,
                _t: PhantomData,
                meta_cache: None,
            }
        })
    }

    /// Recreate a CXLVector from a cacheline.
    pub fn from_cl_sync(addr: *mut Cacheline, alloc: Arc<A>) -> Option<Self> {
        cxl_typed_from_cl_sync::<Self>(addr, |meta| CXLVector {
            alloc,
            base_cl: addr,
            _t: PhantomData,
            meta_cache: Some(meta),
        })
    }

    // Should only be called internally -> Meta has been synced already
    fn grow_sync(&mut self) {
        let new_mem = self
            .alloc
            .allocate(Layout::from_size_align(self.cap() * 2, 64).unwrap())
            .unwrap();

        // TODO copy old content to new memory
        for i in 0..self.len() {
            unsafe {
                //*(new_mem.as_ptr() as *mut T).add(i) = *(self.get_data_start().add(i));
            }
        }

        let alloc_base = new_mem.as_ptr() as *mut Cacheline;
        let alloc_size = new_mem.len();
        cxl_write_sync!((alloc_base => [
            (VEC_CAP_IDX, alloc_size),
            (VEC_CL_START_IDX, alloc_base)
        ]));
    }

    /// Pushes a T. Grows the backing memory if required.
    /// _sync Variants directly push their state changes to backing memory and invalidate local caches.
    /// In general these require a surrounding lock for correct syncronization.
    pub fn push_sync(&mut self, e: T) {
        self.load_metadata_sync();

        trace!(
            "CXLVec::push_sync(e:?) -> marker:{} len:{} cap:{}",
            self.meta_cache.unwrap().d[0],
            self.len(),
            self.cap()
        );

        if self.len() == self.cap() {
            self.grow_sync();
        }

        // Write element to slot -> sync
        unsafe { *self.get_data_start().add(self.len()) = e }

        // Update meta data
        cxl_write_sync!((self.get_base_cl(), VEC_LEN_IDX, self.len() + 1));
    }

    /// Pops a T if possible.
    pub fn pop_sync(&mut self) -> Option<T> {
        self.load_metadata_sync();

        if self.len() == 0 {
            return None;
        }

        cxl_write_sync!((self.get_base_cl(), VEC_LEN_IDX, self.len() - 1));

        unsafe { Some(std::ptr::read(self.get_data_start().add(self.len()))) }
    }

    /// Invalidates all cached entries based on local knowledge of the data
    pub fn invalidate(&self) {
        range_invalidate(
            self.get_data_start() as *mut Cacheline,
            self.len() / (size_of::<T>() / 8),
        );
    }
}

// Sync

impl<T: Sized, A: Allocator> Drop for CXLVector<T, A> {
    fn drop(&mut self) {
        if cxl_typed_drop_guard::<Self>(self.get_base_cl()) {
            if self.cap() != 0 {
                while let Some(_) = self.pop_sync() {}
                let layout = Layout::array::<T>(self.cap()).unwrap();
                unsafe {
                    self.alloc.deallocate(
                        std::ptr::NonNull::new_unchecked(self.get_data_start() as *mut u8),
                        layout,
                    );
                }
            }
        }
    }
}

// Does not enforce sync

use std::ops::Deref;
impl<T: Sized + Debug, A: Allocator> Deref for CXLVector<T, A> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        unsafe { std::slice::from_raw_parts(self.get_data_start(), self.len()) }
    }
}

use std::ops::DerefMut;
impl<T: Sized + Debug, A: Allocator> DerefMut for CXLVector<T, A> {
    fn deref_mut(&mut self) -> &mut [T] {
        unsafe { std::slice::from_raw_parts_mut(self.get_data_start(), self.len()) }
    }
}

impl<T, A: Allocator> CXLSharedState for CXLVector<T, A> {
    /// The actual shared state that must be synced is just a single cacheline that contains
    /// all required information.
    fn required_cxl_shared_state_cachelines_static() -> usize {
        1 // only the meta line is required for construction
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        CXLVector::<T, A>::required_cxl_shared_state_cachelines_static()
    }
    fn get_cxl_type_id() -> u64 {
        0xb00b4269
    }
}

#[cfg(test)]
mod test {
    use super::CXLVector;
    use crate::core::allocator::os::OSAlloc;
    use std::sync::Arc;

    pub fn base() {
        let os_alloc = OSAlloc::create();

        let v: CXLVector<u64, OSAlloc> = CXLVector::new_with_capacity(0, Arc::new(os_alloc));
    }
}

// TODO
// u64 [1] -> ref counter -> drop dann nur wenn auf 0
// Trait dafür.

// Distributed Sort

// Alternative: Sampling für gute Partition?

// Write primitiv -> SIMD Write mit CLWB?
