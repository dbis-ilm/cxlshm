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
#[derive(Debug)]
pub struct CXLVector<T, A>
where
    A: Allocator,
    T: Sized,
{
    // Local
    alloc: Arc<A>,

    // Holds the fields indexed by VEC_*
    meta_cache: Option<Cacheline>,

    // Pointer to the immovable CXL memory shared state
    base_cl: *mut Cacheline,

    // T is needed to determine width of a single Element
    _t: PhantomData<T>,
}

unsafe impl<T: Send, A: Allocator> Send for CXLVector<T, A> {}
unsafe impl<T: Sync, A: Allocator> Sync for CXLVector<T, A> {}

// How many elements are currently in the vector
const VEC_LEN_IDX: usize = 5;
// Capacity of this vector with the current allocation
const VEC_CAP_IDX: usize = 6;
// Offset to new CL after growth call
const VEC_CL_NEW_IDX: usize = 7;

pub const VEC_DEFAULT_CAPACITY: usize = 1;

impl<T, A> CXLVector<T, A>
where
    A: Allocator,
    T: Sized,
{
    /// Pointer to the meta data cacheline of this vector
    #[inline]
    pub fn get_base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.meta_cache.unwrap().d[VEC_LEN_IDX] as usize
    }
    #[inline]
    pub fn cap(&self) -> usize {
        self.meta_cache.unwrap().d[VEC_CAP_IDX] as usize
    }
    /// Pointer to the start of the actual memory of this vector.
    /// Follows directly after the meta data cacheline
    #[inline]
    pub fn get_data_start(&self) -> *mut T {
        let ptr = unsafe { self.get_base_cl().add(1) };
        ptr as *mut T
    }
    pub fn load_metadata_sync(&mut self) {
        self.meta_cache = Some(cxl_read_cacheline_sync(self.get_base_cl()));
        trace!(
            "CXLVec::load_metadata_sync() -> base:{:p} marker:{:x} {} {}",
            self.get_base_cl(),
            self.meta_cache.unwrap().d[0],
            self.meta_cache.unwrap().d[1],
            self.meta_cache.unwrap().d[2]
        );
        // Make sure that we check for a growth that has happened
        let potential_new_meta = self.meta_cache.unwrap().d[VEC_CL_NEW_IDX]; // TODO should be an offset instead
        if potential_new_meta != 0 {
            let new_base_cl = Cacheline::ptr_from_offset(potential_new_meta);
            trace!(
                "CXLVec::load_metadata_sync(base_cl={:p}) detected new data location at {:p}",
                self.base_cl, new_base_cl
            );
            // Set new location
            self.base_cl = new_base_cl;
            // Drop previous allcoation
            // TODO this leaks the old allocation ...
            // Reload from the new location
            self.load_metadata_sync();
        }
    }

    /// `alloc` is the Allocator to use.
    pub fn new(alloc: Arc<A>) -> Self {
        CXLVector::new_with_capacity(0, alloc)
    }

    /// `default_capacity` space that is allocated by default for this CXLVector instance.
    /// `alloc` is the Allocator to use.
    pub fn new_with_capacity(mut default_capacity: usize, alloc: Arc<A>) -> Self {
        if default_capacity == 0 {
            default_capacity = VEC_DEFAULT_CAPACITY;
        }
        let cap = 64 + (default_capacity * size_of::<T>()); // 1 CL of meta data + Actual vector data
        // Allocate backing memory
        let mem = alloc
            .allocate(Layout::from_size_align(cap, 64).unwrap())
            .unwrap();
        // Write meta data cacheline
        let base_cl = mem.as_ptr() as *mut Cacheline;
        let alloc_size = mem.len();

        trace!("CXLVec::init(cap={default_capacity}) -> cl:{base_cl:p} size:{alloc_size}");

        cxl_typed_new_sync::<Self>(base_cl);

        cxl_write_sync!((base_cl => [
            (VEC_LEN_IDX, 0),
            (VEC_CAP_IDX, alloc_size),
            (VEC_CL_NEW_IDX, 0)
        ]));
        CXLVector {
            base_cl,
            alloc,
            _t: PhantomData,
            meta_cache: None,
        }
    }

    /// Recreate a CXLVector from a cacheline.
    pub fn from_cl_sync(addr: *mut Cacheline, alloc: Arc<A>) -> Option<Self> {
        trace!("CXLVec::from_cl_sync(addr={addr:p})");
        // TODO follow new CLs here!
        cxl_typed_from_cl_sync::<Self>(addr, |meta| CXLVector {
            alloc,
            base_cl: addr,
            _t: PhantomData,
            meta_cache: Some(meta),
        })
    }

    // Should only be called internally -> Meta has been synced already
    //
    // Previous allocation will be copied to new location.
    //
    // Previous allocation gets an update so that shared references know
    // about the new location.
    //
    // Then calls drop on the previous allocation.
    //
    fn grow_sync(&mut self) {
        let new_mem = self
            .alloc
            .allocate(Layout::from_size_align(self.cap() * 2, 64).unwrap())
            .unwrap();

        let new_base_cl = new_mem.as_ptr() as *mut Cacheline;
        let new_alloc_size = new_mem.len();
        // Copy meta data to new vector
        cxl_typed_new_sync::<Self>(new_base_cl);
        cxl_write_sync!((new_base_cl => [
            (VEC_LEN_IDX, self.len()),
            (VEC_CAP_IDX, new_alloc_size),
            (VEC_CL_NEW_IDX, 0)
        ]));
        // Update previous allocation to indicate growth
        cxl_write_sync!((
            self.get_base_cl(),
            VEC_CL_NEW_IDX,
            Cacheline::ptr_to_offset(new_base_cl)
        ));
        // Copy data to new vector
        unsafe {
            std::ptr::copy(
                self.get_data_start() as *mut Cacheline,
                new_base_cl.add(1), // Target is the new data pointer!
                self.len(),
            );
        }
        self.base_cl = new_base_cl;

        // TODO Call drop on previous vector

        trace!("CXLVec::grow_sync() -> new base:{new_base_cl:p} size:{new_alloc_size}");
    }

    /// Pushes a `T`. Grows the backing memory if required.
    /// _sync Variants directly push their state changes to backing memory and invalidate local caches.
    /// In general these require a surrounding lock for correct syncronization.
    pub fn push_sync(&mut self, e: T) {
        self.load_metadata_sync();

        trace!(
            "CXLVec::push_sync() -> marker:{:x} refs:{} | len:{} cap:{}",
            self.meta_cache.unwrap().d[0],
            self.meta_cache.unwrap().d[1],
            self.len(),
            self.cap()
        );

        if self.len() == self.cap() {
            self.grow_sync();
        }

        // Write element to slot -> sync
        unsafe {
            let data_ptr = self.get_data_start().add(self.len());
            //trace!("{:p} {} -> {data_ptr:p}", self.get_data_start(), self.len());
            *data_ptr = e
        };

        // Update meta data
        cxl_write_sync!((self.get_base_cl(), VEC_LEN_IDX, self.len() + 1));
        // Update local state
        self.meta_cache.unwrap().d[VEC_LEN_IDX] = self.meta_cache.unwrap().d[VEC_LEN_IDX] + 1;
    }

    /// Pops a T if possible.
    pub fn pop_sync(&mut self) -> Option<T> {
        self.load_metadata_sync();

        trace!(
            "CXLVec::pop_sync() ->  marker:{:x} refs:{} | len:{} cap:{}",
            self.meta_cache.unwrap().d[0],
            self.meta_cache.unwrap().d[1],
            self.len(),
            self.cap()
        );

        if self.len() == 0 {
            return None;
        }

        cxl_write_sync!((self.get_base_cl(), VEC_LEN_IDX, self.len() - 1));

        // Get the data pointer
        let d = unsafe {
            let data_ptr = self.get_data_start().add(self.len() - 1);
            //trace!("{:p} {} -> {data_ptr:p}", self.get_data_start(), self.len()-1);
            Some(std::ptr::read(data_ptr))
        };
        if d.is_some() {
            // Update local counter state
            self.meta_cache.unwrap().d[VEC_LEN_IDX] = self.meta_cache.unwrap().d[VEC_LEN_IDX] - 1;
        }
        d
    }

    /// Invalidates all cached entries based on local knowledge of the data
    pub fn invalidate(&self) {
        range_invalidate(
            self.get_data_start() as *mut Cacheline,
            self.len() / (size_of::<T>() / 8),
        );
    }

    /// Reloads the metadata from the shared state
    pub fn reload(&mut self) {
        self.load_metadata_sync();
    }
}

// Sync

impl<T: Sized, A: Allocator> Drop for CXLVector<T, A> {
    fn drop(&mut self) {
        trace!("CXLVec::drop(addr={:p})", self.get_base_cl());
        if cxl_typed_drop_guard::<Self>(self.get_base_cl()) {
            if self.cap() != 0 {
                // Drop each individual element
                while let Some(_) = self.pop_sync() {}
                // Drop the allocation
                let layout = Layout::array::<T>(self.cap()).unwrap();
                unsafe {
                    self.alloc.deallocate(
                        std::ptr::NonNull::new_unchecked(self.get_base_cl() as *mut u8),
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
    use crate::core::{allocator::os::OSAlloc, utils::set_global_offset};
    use std::sync::Arc;

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let os_alloc = OSAlloc::create();

        set_global_offset(0);

        let mut v: CXLVector<u64, OSAlloc> = CXLVector::new(Arc::new(os_alloc));

        assert!(v.pop_sync() == None);

        v.push_sync(1u64);
        let v_pop_1 = v.pop_sync();
        assert!(v_pop_1.is_some());
        let n = v_pop_1.unwrap();
        assert!(n == 1u64);

        assert!(v.pop_sync().is_none());
        assert!(v.is_empty());

        // Force a grow
        for i in 0..=v.cap() {
            v.push_sync(i as u64 + 1);
        }
        v.reload(); // Last push hasnt been locally updated yet
        // Capacity should have increased
        assert!(v.cap() >= 10);
        assert!(v.len() < v.cap());
        assert!(v.len() != 0);

        let org_cap = v.cap();
        let org_len = v.len();

        // Recreate the vec again and check it shows the same entries
        let mut v2: CXLVector<u64, OSAlloc> =
            CXLVector::from_cl_sync(v.get_base_cl(), Arc::new(os_alloc)).unwrap();
        assert!(v2.cap() == org_cap);
        assert!(v2.len() == org_len);

        // Make sure both vector point to the same underlying structure
        assert!(v.get_base_cl() == v2.get_base_cl());
        assert!(v.len() == v2.len());
        assert!(v.cap() == v2.cap());

        // Changes should be reflected by both vectors
        v2.pop_sync();

        assert!(v.len() == v2.len());
        assert!(v.cap() == v2.cap());

        for i in v.iter() {
            let value = *i;
            assert!(value != 0);
        }

        // TODO test: from_sync -> grow on org -> check that new from_sync on old ptr yields new state
    }
}
