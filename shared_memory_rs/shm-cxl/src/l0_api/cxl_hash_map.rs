use std::alloc::Layout;
use std::hash::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::sync::Arc;

use allocator_api2::alloc::Allocator;
use llfree::TreesLock;

use crate::cxl_write;
use crate::l0_api::cxl_mutex::TournamentPetersonLock;
use crate::l0_api::cxl_primitives::{CXLSharedState, Cacheline, cxl_read_cacheline, cxl_write_cl};

// How many offsets we store on a Cacheline
const OFFSETS_PER_CL: usize = 8;

/// CXL State data:
///--------------------------------
/// | MetaData (Buckets) |
/// --------------------------------
/// | Offset to bucket 0 | Offset |
pub struct CXLHashMap<V, A>
where
    V: Eq + Hash,
    A: Allocator,
{
    offset_base: *mut Cacheline,
    alloc: Arc<A>,
    buckets: u64,

    // Remote state
    // ------------
    // Metadata
    base: *mut Cacheline,
    // Cachlines that contain the offsets
    cl_bucket_offsets: *mut Cacheline,
    // Per Bucket lock
    cl_bucket_locks: *mut Cacheline,

    v: PhantomData<V>,
}

impl<V, A> CXLHashMap<V, A>
where
    V: Eq + Hash,
    A: Allocator,
{
    fn bucket_offset_to_addr(&self, offset: u64) -> *mut Cacheline {
        unsafe { self.offset_base.add(offset as usize / 64) }
    }
    fn bucket_addr_to_offset(&self, addr: *mut Cacheline) -> u64 {
        (addr as usize - self.offset_base as usize) as u64
    }

    pub fn try_new(
        base: *mut Cacheline,
        offset_base: *mut Cacheline,
        hosts: usize,
        alloc: Arc<A>,
    ) -> anyhow::Result<Self> {
        // TODO alloc the space and place this struct into the allocation

        let buckets = 4 * OFFSETS_PER_CL;

        cxl_write!( (base => [(0, buckets), (1, offset_base as usize)]) );
        let cl_bucket_offsets = unsafe { base.add(1) };

        // Determine required cachelines for amount of buckets
        let required_cl_for_buckets = buckets / OFFSETS_PER_CL;

        // Init all the locks
        let cl_bucket_locks = unsafe { cl_bucket_offsets.add(required_cl_for_buckets) };
        let mut next_cl = cl_bucket_locks;
        for i in 0..buckets {
            let l = TournamentPetersonLock::init(next_cl, hosts);
            next_cl = unsafe { next_cl.add(l.required_cxl_shared_state_cachelines() * i) };
        }

        Ok(CXLHashMap {
            buckets: buckets as u64,
            offset_base,
            alloc,
            base,
            cl_bucket_offsets,
            cl_bucket_locks,
            v: PhantomData,
        })
    }

    pub fn form_cl(addr: *mut Cacheline) -> Self {
        let cl = cxl_read_cacheline(addr);
        let buckets = cl.d[0];

        unimplemented!()
    }

    pub fn calc_bucket_idx(&self, value: &V) -> usize {
        let mut hasher = DefaultHasher::new(); // TODO there is a trait that does this better?
        value.hash(&mut hasher);
        (hasher.finish() % self.buckets) as usize
    }

    /// Adds ``
    pub fn insert(& self, value: V) {
        let bucket_idx = self.calc_bucket_idx(&value);
        let cl_idx = bucket_idx / OFFSETS_PER_CL;

        let lock_cl = unsafe { self.cl_bucket_locks.add(bucket_idx) };
        let lock = TournamentPetersonLock::from_cl(lock_cl);

        lock.lock();

        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let mut cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        let bucket_offset = cl.d[u64_idx];

        match bucket_offset == 0 {
            // Need to alloc new bucket and set offset to allocated bucket
            true => {
                let bucket = CXLHashMapBucket::new(self.alloc.clone());
                cl.d[u64_idx] = self.bucket_addr_to_offset(bucket.get_base());
                cxl_write_cl(bucket_cl, &cl);
                bucket
            }
            // Append to existing bucket
            false => CXLHashMapBucket::from_cl(
                self.bucket_offset_to_addr(bucket_offset),
                self.alloc.clone(),
            ),
        }
        .insert(value);

        lock.unlock();
    }

    /// Checks wether `value` is present in the hashmap
    pub fn contains_value(&self, value: V) -> bool {
        let bucket_idx = self.calc_bucket_idx(&value);
        let cl_idx = bucket_idx / OFFSETS_PER_CL;

        let lock_cl = unsafe { self.cl_bucket_locks.add(bucket_idx) };
        let lock = TournamentPetersonLock::from_cl(lock_cl);

        lock.lock();

        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        let bucket_offset = cl.d[u64_idx];

        let result = match bucket_offset == 0 {
            true => false,
            false => CXLHashMapBucket::from_cl(
                self.bucket_offset_to_addr(bucket_offset),
                self.alloc.clone(),
            )
            .contains_key(value)
        };

        lock.unlock();

        result
    }


    pub fn remove(&self, value: V) {
        let bucket_idx = self.calc_bucket_idx(&value);
        let cl_idx = bucket_idx / OFFSETS_PER_CL;

        let lock_cl = unsafe { self.cl_bucket_locks.add(bucket_idx) };
        let lock = TournamentPetersonLock::from_cl(lock_cl);

        lock.lock();

        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        let bucket_offset = cl.d[u64_idx];

        match bucket_offset == 0 {
            true => {},
            false => CXLHashMapBucket::from_cl(
                self.bucket_offset_to_addr(bucket_offset),
                self.alloc.clone(),
            )
            .remove(value)
        };

        lock.unlock();
    }
}

impl<V, A> Drop for CXLHashMap<V, A>
where
    V: Eq + Hash,
    A: Allocator,
{
    fn drop(&mut self) {
        // Go to each bucket and drop it
        // Then drop map itself
    }
}

impl<V, A> CXLSharedState for CXLHashMap<V, A>
where
    V: Eq + Hash,
    A: Allocator,
{
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        //(self.free_memory_start as usize - self.bit_map_start as usize) / 64
        unimplemented!()
        //1 + Buckets / CL + Buckets * Locks
    }
}

///
pub struct CXLHashMapBucket<V, A>
where
    V: Eq,
    A: Allocator,
{
    // Shared state
    alloc_base: *mut Cacheline,
    alloc_size_bytes: u64, // Size of the backing allocation in bytes
    elem_counter: u64,

    // Local
    alloc: Arc<A>,

    t: PhantomData<V>,
}

impl<V, A> CXLHashMapBucket<V, A>
where
    V: Eq,
    A: Allocator,
{
    /// Used to calculate the offset to this struct in shared memory
    pub fn get_base(&self) -> *mut Cacheline {
        self.alloc_base
    }
    pub fn get_data_start(&self) -> *mut Cacheline {
        unsafe{self.get_base().add(1)}
    }

    pub fn from_cl(addr: *mut Cacheline, alloc: Arc<A>) -> Self {
        let meta = cxl_read_cacheline(addr);
        CXLHashMapBucket {
            alloc_base: addr,
            alloc_size_bytes: meta.d[0],
            elem_counter: meta.d[1],
            alloc,
            t: PhantomData,
        }
    }

    pub fn new(alloc: Arc<A>) -> Self {
        let mem = alloc.allocate(Layout::new::<V>()).unwrap();
        CXLHashMapBucket {
            alloc_base: mem.as_ptr() as *mut Cacheline,
            alloc_size_bytes: mem.len() as u64,
            elem_counter: 0,
            alloc,
            t: PhantomData,
        }
    }

    pub fn insert(&self, v: V) {
        let s = std::mem::size_of::<V>();
        // Find next free slot
        let free_space_start = unsafe {(self.get_data_start() as *mut u8).add(self.elem_counter as usize * s)};
        // Place v

        // Update shared state

    }

    pub fn contains_key(&self, v: V) -> bool {
        false
    }

    pub fn remove(&self, v: V) {}
}
