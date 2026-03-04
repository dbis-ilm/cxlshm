use std::collections::HashMap;
use std::path::Path;

use shm_cxl::{
    mutex::{Mutex, PetersonLock},
    primitives::{Cacheline, cxl_write_b1},
    utils::{CXLRegion, open_cxl_dev, two_host_sync},
};

// ────────────────────────────────────────────────────────────────────
// DataFusion Index
// ────────────────────────────────────────────────────────────────────

///
#[derive(Debug)]
pub struct Index {
    cxl: Option<CXLSharedMemoryDataStruct>,
    pub entries: HashMap<String, Vec<usize>>,
}

impl Index {
    pub fn init(path: impl AsRef<Path>, len: usize) -> Self {
        // Try to connec to a shared index
        match open_cxl_dev(path, len) {
            Err(_) => Self {
                cxl: None,
                entries: HashMap::new(),
            },
            Ok(r) => {
                let id = two_host_sync(&r);

                Index {
                    cxl: Some(CXLSharedMemoryDataStruct::init(&r, id)),
                    entries: HashMap::new(),
                }
            }
        }
    }

    pub fn lookup(&self, value: &str) -> Option<&Vec<usize>> {
        self.entries.get(value)
    }
}

// ────────────────────────────────────────────────────────────────────
// Shared Memory Data structure
// ────────────────────────────────────────────────────────────────────

/// In memory representation of where shared structures reside
#[derive(Debug)]
pub struct CXLSharedMemoryDataStruct {
    /// We need a lock to coordinate reads/writes
    lock: PetersonLock,
    /// The flat hash map data structure
    map: *mut Cacheline,
}

impl CXLSharedMemoryDataStruct {
    pub fn init(r: &CXLRegion, id: usize) -> Self {
        // First three cachelines are used by the lock
        let lock_ptr = r.region_start_addr() as *mut Cacheline;
        let l = PetersonLock::init(lock_ptr, id).unwrap();

        // Rest is free to grab by the flat HashMap
        let flat_hash_map_ptr = unsafe { lock_ptr.offset(3) }; // TODO make sure this is correct!

        let mut ret = CXLSharedMemoryDataStruct {
            lock: l,
            map: flat_hash_map_ptr,
        };

        cxl_flat_hash_map_init(&mut ret, 20);

        ret
    }

    pub fn lock(&mut self) {
        self.lock.lock();
    }
    pub fn unlock(&mut self) {
        self.lock.unlock();
    }
}
unsafe impl Send for CXLSharedMemoryDataStruct {}
unsafe impl Sync for CXLSharedMemoryDataStruct {}

// ────────────────────────────────────────────────────────────────────
// Flat HashMap that can be placed in CXL shared memory
// ────────────────────────────────────────────────────────────────────

const EMPTY: u64 = u64::MAX;
const TOMBSTONE: u64 = u64::MAX - 1;

/// Header
#[repr(C, align(64))]
pub struct CXLFlatHashMapHeader {
    capacity: u64,
    _pad: [u64; 7],
}

/// A single slot in the hash table fits in one cacheline.
#[repr(C, align(64))]
pub struct CXLFlatHashMapSlot {
    key: u64,
    value: u64,
    _pad: [u64; 6],
}

pub fn cxl_flat_hash_map_get_capactiy(ptr: &CXLSharedMemoryDataStruct) -> u64 {
    let m = ptr.map as *mut CXLFlatHashMapHeader;
    unsafe { (*m).capacity }
}
pub fn cxl_flat_hash_map_get_slot_ptr(ptr: &CXLSharedMemoryDataStruct) -> *mut Cacheline {
    unsafe { ptr.map.offset(1) }
}

/// Initialize the map in already-mmap'd memory.
pub fn cxl_flat_hash_map_init(ptr: &mut CXLSharedMemoryDataStruct, capacity: usize) {
    //
    ptr.lock();

    cxl_write_b1(ptr.map, capacity as u64);
    for i in 0..capacity {
        cxl_write_b1(unsafe { ptr.map.offset(i as isize + 1) }, EMPTY);
    }

    ptr.unlock();
}

/// Insert or update. Returns false if table is full.
pub unsafe fn insert(d: &mut CXLSharedMemoryDataStruct, key: u64, value: u64) -> bool {
    assert!(key != EMPTY && key != TOMBSTONE, "key is reserved");
    let cap = cxl_flat_hash_map_get_capactiy(d);
    let mut idx = hash(key) & (cap - 1);

    // TODO

    false // full
}

/// Returns the value if found.
pub unsafe fn get(d: &mut CXLSharedMemoryDataStruct, key: u64) -> Option<u64> {
    let cap = cxl_flat_hash_map_get_capactiy(d);
    let mut idx = hash(key) & (cap - 1);

    // TODO

    None
}

/// Removes a key. Uses tombstone so probing chains stay intact.
pub unsafe fn remove(d: &CXLSharedMemoryDataStruct, key: u64) -> bool {
    let cap = cxl_flat_hash_map_get_capactiy(d);
    let mut idx = hash(key) & (cap - 1);

    // TODO

    false
}

fn hash(key: u64) -> u64 {
    // Fibonacci hashing
    key.wrapping_mul(0x9e3779b97f4a7c15)
}
