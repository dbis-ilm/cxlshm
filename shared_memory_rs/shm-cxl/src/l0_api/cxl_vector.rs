use crate::cxl_write_sync;
use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::cxl_primitives::cxl_read_cacheline_sync;
use crate::l0_api::cxl_primitives_v2::range_invalidate;
use allocator_api2::alloc::Allocator;
use log::error;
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
///---------------------------------
/// | MetaData (marker, len, cap, cl_start*)   |
/// --------------------------------
///
/// *cl_start:
/// --------------------------------
/// | T ...                     |
/// --------------------------------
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
    alloc_base: *mut Cacheline,

    // T is needed to determine width of a single Element
    _t: PhantomData<T>,
}

unsafe impl<T: Send, A: Allocator> Send for CXLVector<T, A> {}
unsafe impl<T: Sync, A: Allocator> Sync for CXLVector<T, A> {}

const VALID_MARKER: u64 = 0xb00b4269;

const VEC_MARKER_IDX: usize = 0;
const VEC_LEN_IDX: usize = 1;
const VEC_CAP_IDX: usize = 2;
const VEC_CL_START_IDX: usize = 3;

impl<T, A> CXLVector<T, A>
where
    A: Allocator,
    T: Sized,
{
    /// Used to calculate the offset to this struct in shared memory
    #[inline]
    pub fn get_base(&self) -> *mut Cacheline {
        self.alloc_base
    }
    #[inline]
    pub fn load_metadata_sync(&mut self) {
        self.meta_cache = Some(cxl_read_cacheline_sync(self.get_base()))
    }
    #[inline]
    pub fn meta_is_valid(&self) -> bool {
        self.meta_cache.unwrap().d[0] == VALID_MARKER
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
        let alloc_base = mem.as_ptr() as *mut Cacheline;
        let alloc_size = mem.len();
        cxl_write_sync!((alloc_base => [
            (VEC_MARKER_IDX,VALID_MARKER),
            (VEC_LEN_IDX, 0),
            (VEC_CAP_IDX, alloc_size),
            (VEC_CL_START_IDX, alloc_base)
        ]));

        CXLVector {
            alloc_base,
            alloc,
            _t: PhantomData,
            meta_cache: None,
        }
    }

    /// Recreate a CXLVector from a cacheline.
    pub fn from_cl_sync(addr: *mut Cacheline, alloc: Arc<A>) -> Option<Self> {
        let meta = cxl_read_cacheline_sync(addr);
        if meta.d[0] != VALID_MARKER {
            error!("CXLVec encountered invalid haeder");
            None
        } else {
            Some(CXLVector {
                alloc,
                alloc_base: addr,
                _t: PhantomData,
                meta_cache: Some(meta),
            })
        }
    }

    // Should only be called internally -> Meta has been synced already
    fn grow_sync(&mut self) {
        let new_mem = self
            .alloc
            .allocate(Layout::from_size_align(self.cap() * 2, 64).unwrap())
            .unwrap();

        // TODO copy old content to new memory

        let alloc_base = new_mem.as_ptr() as *mut Cacheline;
        let alloc_size = new_mem.len();
        cxl_write_sync!((alloc_base => [
            (VEC_MARKER_IDX,VALID_MARKER),
            (VEC_LEN_IDX, 0),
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
            self.meta_cache.unwrap().d[VEC_MARKER_IDX],
            self.len(),
            self.cap()
        );

        if self.len() == self.cap() {
            self.grow_sync();
        }

        // Write element to slot -> sync
        unsafe { *self.get_data_start().add(self.len()) = e }

        // Update meta data
        cxl_write_sync!((self.get_base(), VEC_LEN_IDX, self.len() + 1));
    }

    /// Pops a T if possible.
    pub fn pop_sync(&mut self) -> Option<T> {
        self.load_metadata_sync();

        if self.len() == 0 {
            return None;
        }

        cxl_write_sync!((self.get_base(), VEC_LEN_IDX, self.len() - 1));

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

impl<T: Sized, A: Allocator> Drop for CXLVector<T,A> {
    fn drop(&mut self) {
        if self.cap() != 0 {
            while let Some(_) = self.pop_sync() {}
            let layout = Layout::array::<T>(self.cap()).unwrap();
            unsafe {
                self.alloc.deallocate(std::ptr::NonNull::new_unchecked(self.get_data_start() as *mut u8), layout);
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

#[cfg(test)]
mod test {}
