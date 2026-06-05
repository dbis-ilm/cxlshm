use std::alloc::Layout;
use std::hash::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use allocator_api2::alloc::Allocator;
use llfree::TreesLock;
use log::debug;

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
/// --------------------------------

#[derive(Debug)]
pub struct CXLHashMap<A>
where
    A: Allocator,
{
    offset_base: *mut Cacheline,

    buckets: u64,
    bucket_value_size: usize,
    lock_size_in_cls: usize,

    alloc: Arc<A>,

    // Remote state
    // ------------
    // Metadata
    base: *mut Cacheline,
    // Cachlines that contain the offsets
    cl_bucket_offsets: *mut Cacheline,
    // Per Bucket lock
    cl_bucket_locks: *mut Cacheline,
}

const HM_VALID_MARKER: u64 = 0xdeadb00b;

/*
 * Idea: Put all the locks inside the same lock?
 *
 */

impl<A> CXLHashMap<A>
where
    A: Allocator,
{
    fn bucket_offset_to_addr(&self, offset: u64) -> *mut Cacheline {
        unsafe { self.offset_base.add(offset as usize / 64) }
    }
    fn bucket_addr_to_offset(&self, addr: *mut Cacheline) -> u64 {
        debug!("self.offset_base {:p} base: {addr:p}", self.offset_base);
        (addr as usize - self.offset_base as usize) as u64
    }

    pub fn try_new(
        offset_base: *mut Cacheline,
        bucket_value_size: usize,
        hosts: usize,
        alloc: Arc<A>,
    ) -> anyhow::Result<Self> {
        // alloc the space and place this struct into the allocation
        let mem = alloc
            .allocate(Layout::from_size_align(1024, 64).unwrap())
            .unwrap();
        let base = mem.as_ptr() as *mut Cacheline;

        let buckets = 4 * OFFSETS_PER_CL;

        // Metadata
        cxl_write!( (base => [(0, HM_VALID_MARKER),(1, buckets), (2, bucket_value_size)]) );
        let cl_bucket_offsets = unsafe { base.add(1) };

        // Determine required cachelines for amount of buckets
        let required_cls_for_buckets = buckets / OFFSETS_PER_CL;

        // Init all the locks
        let cl_bucket_locks = unsafe { cl_bucket_offsets.add(required_cls_for_buckets) };
        let mut next_cl = cl_bucket_locks;
        let mut lock_size = 0;
        for _ in 0..buckets {
            let l = TournamentPetersonLock::init(next_cl, hosts);
            lock_size = l.required_cxl_shared_state_cachelines();
            next_cl = unsafe { next_cl.add(lock_size) };
        }

        debug!(
            "try_new({offset_base:p}, {bucket_value_size}) -> {base:p} {cl_bucket_offsets:p} {cl_bucket_locks:p}"
        );

        Ok(CXLHashMap {
            buckets: buckets as u64,
            bucket_value_size,
            offset_base,
            alloc,
            base,
            cl_bucket_offsets,
            cl_bucket_locks,
            lock_size_in_cls: lock_size,
        })
    }

    pub fn form_cl(offset_base: *mut Cacheline, addr: *mut Cacheline, alloc: Arc<A>) -> Self {
        let cl = cxl_read_cacheline(addr);
        if cl.d[0] != HM_VALID_MARKER {
            panic!("CXLHashMap encountered invalid header");
        }
        let buckets = cl.d[1] as usize;
        let bucket_value_size = cl.d[2];

        let cl_bucket_offsets = unsafe { addr.add(1) };
        let required_cl_for_buckets = buckets / OFFSETS_PER_CL;
        let cl_bucket_locks = unsafe { cl_bucket_offsets.add(required_cl_for_buckets) };

        let next_cl = cl_bucket_locks;
        let lock_at_idx_1 = TournamentPetersonLock::from_cl(next_cl);
        let lock_size_in_cls = lock_at_idx_1.required_cxl_shared_state_cachelines();

        CXLHashMap {
            buckets: buckets as u64,
            bucket_value_size: bucket_value_size as usize,
            offset_base,
            alloc,
            base: addr,
            cl_bucket_offsets,
            cl_bucket_locks,
            lock_size_in_cls,
        }
    }

    pub fn calc_bucket_idx(&self, key: u64) -> usize {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        let idx = (hasher.finish() % self.buckets) as usize;
        debug!("calc_bucket_idx({key}) -> {idx}");
        idx
    }

    pub fn get_lock_of_bucket(&self, bucket_idx: usize) -> TournamentPetersonLock {
        let lock_cl = unsafe { self.cl_bucket_locks.add(self.lock_size_in_cls * bucket_idx) };
        TournamentPetersonLock::from_cl(lock_cl)
    }

    pub fn get_bucket_offset(&self, bucket_idx: usize) -> u64 {
        let cl_idx = bucket_idx / OFFSETS_PER_CL;
        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        let offset = cl.d[u64_idx];
        debug!("get_bucket_offset({bucket_idx}) -> {offset}");
        offset
    }

    pub fn set_bucket_offset(&self, bucket_idx: usize, offset: u64) {
        let cl_idx = bucket_idx / OFFSETS_PER_CL;
        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let mut cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        cl.d[u64_idx] = offset;
        debug!("cl {cl_idx} is: {cl:?}");
        cxl_write_cl(bucket_cl, &cl);
    }

    ///
    pub fn insert(&self, key: u64, value: *const u8) {
        debug!("insert(key:{key}, value:{value:p})");

        let bucket_idx = self.calc_bucket_idx(key);

        let lock = self.get_lock_of_bucket(bucket_idx);

        lock.lock();

        let bucket_offset = self.get_bucket_offset(bucket_idx);
        match bucket_offset == 0 {
            // Need to alloc new bucket and set offset to allocated bucket
            true => {
                let bucket = CXLHashMapBucket::new(self.bucket_value_size, self.alloc.clone());
                self.set_bucket_offset(bucket_idx, self.bucket_addr_to_offset(bucket.get_base()));
                bucket
            }
            // Append to existing bucket
            false => CXLHashMapBucket::from_cl(
                self.bucket_offset_to_addr(bucket_offset),
                self.alloc.clone(),
            ),
        }
        .insert(key, value);

        lock.unlock();
    }

    ///
    pub fn get_values(&self, key: u64) -> Vec<*const u8> {
        let bucket_idx = self.calc_bucket_idx(key);

        let lock = self.get_lock_of_bucket(bucket_idx);
        lock.lock();

        let bucket_offset = self.get_bucket_offset(bucket_idx);
        let result = match bucket_offset == 0 {
            true => vec![],
            false => {
                let b = CXLHashMapBucket::from_cl(
                    self.bucket_offset_to_addr(bucket_offset),
                    self.alloc.clone(),
                );
                b.get_values(key)
            }
        };

        lock.unlock();

        result
    }

    pub fn remove(&self, key: u64) {
        let bucket_idx = self.calc_bucket_idx(key);
        let cl_idx = bucket_idx / OFFSETS_PER_CL;

        let lock_cl = unsafe { self.cl_bucket_locks.add(bucket_idx) };
        let lock = TournamentPetersonLock::from_cl(lock_cl);

        lock.lock();

        let bucket_cl = unsafe { self.cl_bucket_offsets.add(cl_idx) };
        let cl = cxl_read_cacheline(bucket_cl);
        let u64_idx = bucket_idx % OFFSETS_PER_CL;
        let bucket_offset = cl.d[u64_idx];

        match bucket_offset == 0 {
            true => {}
            false => CXLHashMapBucket::from_cl(
                self.bucket_offset_to_addr(bucket_offset),
                self.alloc.clone(),
            )
            .remove(key),
        };

        lock.unlock();
    }
}

impl<A> Drop for CXLHashMap<A>
where
    A: Allocator,
{
    fn drop(&mut self) {
        // Go to each bucket and drop it
        // Then drop map itself
    }
}

impl<A> CXLSharedState for CXLHashMap<A>
where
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
pub struct CXLHashMapBucket<A>
where
    A: Allocator,
{
    // Shared state
    alloc_base: *mut Cacheline,
    alloc_size_bytes: u64, // Size of the backing allocation in bytes
    bucket_slot_size: usize,
    elem_counter: u64,

    // Local
    alloc: Arc<A>,
}

const HMB_VALID_MARKER: u64 = 0xb00b1320;

impl<A> CXLHashMapBucket<A>
where
    A: Allocator,
{
    /// Used to calculate the offset to this struct in shared memory
    pub fn get_base(&self) -> *mut Cacheline {
        self.alloc_base
    }
    pub fn get_data_start(&self) -> *mut Cacheline {
        unsafe { self.get_base().add(1) }
    }

    pub fn new(bucket_slot_size: usize, alloc: Arc<A>) -> Self {
        // sizeof(k) + sizeof(v)
        let elem_size = 8 + bucket_slot_size;
        let mem = alloc
            .allocate(Layout::from_size_align(elem_size * 10, 64).unwrap())
            .unwrap();
        let alloc_base = mem.as_ptr() as *mut Cacheline;
        let alloc_size = mem.len();
        cxl_write!((alloc_base => [(0,HMB_VALID_MARKER),(1, alloc_size),(2, bucket_slot_size),(3, 0)]));
        CXLHashMapBucket {
            alloc_base,
            alloc_size_bytes: alloc_size as u64,
            bucket_slot_size,
            elem_counter: 0,
            alloc,
        }
    }

    pub fn from_cl(addr: *mut Cacheline, alloc: Arc<A>) -> Self {
        let meta = cxl_read_cacheline(addr);
        if meta.d[0] != HMB_VALID_MARKER {
            panic!("CXLHashMapBucket encountered invalid haeder");
        }
        CXLHashMapBucket {
            alloc_base: addr,
            alloc_size_bytes: meta.d[1],
            bucket_slot_size: meta.d[2] as usize,
            elem_counter: meta.d[3],
            alloc,
        }
    }

    pub fn insert(&self, key: u64, value: *const u8) {
        debug!("bucket::insert({key}, {value:p})");
        // Find next free slot
        // Offset is sizeof(key) + sizeof(value) * elem_counter
        let mut free_space_start = unsafe {
            (self.get_data_start() as *mut u8)
                .add(self.elem_counter as usize * (self.bucket_slot_size as usize))
        };
        // Place key
        unsafe { *(free_space_start as *mut u64) = key };
        free_space_start = unsafe { free_space_start.add(8) };
        // Place value
        unsafe { std::ptr::copy_nonoverlapping(value, free_space_start, self.bucket_slot_size) };
        // TODO flush?
        // Update shared state
        cxl_write!((self.alloc_base, 3, self.elem_counter + 1));
    }

    pub fn get_values(&self, key: u64) -> Vec<*const u8> {
        debug!("bucket::get_values({key}) -> elems:{} bucket_slot_size:{}", self.elem_counter, self.bucket_slot_size);
        let base_data_ptr = unsafe { self.alloc_base.add(1) } as *mut u8;
        let mut result_vec = vec![];
        let target_cl = base_data_ptr as *mut Cacheline;
        // Iterate keys
        for i in 0..self.elem_counter {
            // TODO improve logic to only re issue read when needed
            let _ = cxl_read_cacheline(target_cl);
            let key_ptr = unsafe { base_data_ptr.add((i * self.bucket_slot_size as u64) as usize) as *mut u64 };
            let current_key = unsafe { *key_ptr };
            debug!("[{key_ptr:p}] {current_key} ? {key}");
            if current_key == key {
                // Push value pointer to list
                result_vec.push(unsafe { key_ptr.add(1) } as *const u8);
            }
        }
        result_vec
    }

    pub fn remove(&self, key: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::l1_api::mm_alloc_cxl::CXL_ALLOC_MIN_SIZE;

    use log::*;
    use std::alloc::Layout;

    pub struct DummyValue {
        pub d: [u8; 4],
    }
    impl DummyValue {
        pub fn from_values() -> Self {
            DummyValue { d: [0, 1, 2, 3] }
        }

        pub fn as_slice(&self) -> *const u8 {
            &self.d[0]
        }
    }

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let block_size = CXL_ALLOC_MIN_SIZE;
        let mem_size = block_size * 512 * 3;
        let mem = unsafe { std::alloc::alloc(Layout::from_size_align(mem_size, 64).unwrap()) };
        info!("{mem:p} mem start");

        let bucket_value_size = 4 * 8;
        let hm = CXLHashMap::try_new(
            mem as *mut Cacheline,
            bucket_value_size,
            4,
            Arc::new(std::alloc::System),
        )
        .unwrap();
        info!("{hm:?}");

        let dummy_value1 = DummyValue::from_values();
        hm.insert(1, dummy_value1.as_slice());
        hm.insert(1, dummy_value1.as_slice());
        hm.insert(2, dummy_value1.as_slice());
        hm.insert(3, dummy_value1.as_slice());

        let keys = hm.get_values(1);
        assert_eq!(keys.len(), 2);
        debug!("{keys:?}");
        for i in keys {
            assert_eq!(unsafe{*i}, 0);
            assert_eq!(unsafe{*(i.add(1))}, 1);
            assert_eq!(unsafe{*(i.add(2))}, 2);
            assert_eq!(unsafe{*(i.add(3))}, 3);
        }
    }
}
