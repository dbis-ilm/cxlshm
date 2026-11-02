use crate::core::{Cacheline, cxl_read_cacheline_sync};
use crate::cxl::Ctx;
use crate::cxl_write_sync;

// ------------------------------------------------------
// CXLSizedObject trait
// ------------------------------------------------------

/// A trait that allows calcuation of the actual size of a CXL resident data structure.
/// Copy + Clone are here to enforece that state for CXL objects actually resides in CXL shared memory
/// and not in the struct itself.
pub trait CXLConfigurationObject: std::fmt::Debug {
    /// Cachelines reserved for this type's slot in the segment layout.
    fn required_cachelines(ctx: &Ctx) -> usize;
    fn required_bytes(ctx: &Ctx) -> usize {
        CXLConfigurationObject::required_cachelines(ctx) * 64
    }
}

// ------------------------------------------------------
// CXLObject trait
// ------------------------------------------------------

pub trait CXLObject {
    /// Object Type ID is a unique per object ID for T.
    /// During recovery or from_cl this is checked to be the expected value.
    fn obj_type_id() -> u64;

    /// Start of the metadata
    fn base_cl(&self) -> *mut Cacheline;
    /// Returns the first cacheline after the metadata
    fn start_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl().add(1) }
    }

    /// Return pointer to first cacheline after the object itself
    fn next_cl(&self) -> *mut Cacheline {
        let size_in_cl = self.cxl_sized_obj_get_size_cl();
        unsafe { self.base_cl().add(size_in_cl) }
    }

    /// Returns the occupied size in cachelines of this CXLObject
    /// Includes the metadat itself so its Size<MetaData> + Size<T>
    fn cxl_sized_obj_get_size_cl(&self) -> usize {
        // TODO maybe just a plain read? This shouldnt change during runtime?
        // But it happens maybe once during lifetime so maybe ok to have it as a remote read?
        cxl_read_cacheline_sync(self.base_cl()).d[OBJ_SIZE_CL_IDX] as usize
    }

    // During recover of from_cl this should be validated as well
    //fn checksum()->

    // fn new() calls new or from_cl depending on id
    // fn new_with_alloc(A: impl Alloc, ctx) -> new()
    // fn from_cl(base_cl, ctx) -> T Panics if not T
    // fn init(base_cl, ctx) -> T
}

const TYPE_ID_IDX: usize = 0;
const REF_COUNTER_IDX: usize = 1;
const OBJ_SIZE_CL_IDX: usize = 2;

pub const CUSTOM_FIELD_IDX_START: usize = 3;
pub const CUSTOM_FIELD_IDX_END: usize = 7;

/// Creates the allocation metadata for a newly created data structure.
/// Requires external locking.
/// Returns a pointer to the address directly after the metadata.
pub fn cxl_sized_obj_new<S: CXLObject>(
    base_cl: *mut Cacheline,
    obj_size_cls: u64,
) -> *mut Cacheline {
    cxl_write_sync!((base_cl => [
        (TYPE_ID_IDX, S::obj_type_id()),
        (REF_COUNTER_IDX, 1),
        (OBJ_SIZE_CL_IDX, obj_size_cls)
    ]));
    // Return
    unsafe { base_cl.add(1) }
}

///Increments the reference counter resident in shared memory.
/// `build` allows using the unused fields in the `base_cl`.
/// Requires external locking.
pub fn cxl_sized_obj_from_cl_sync<S: CXLObject>(
    base_cl: *mut Cacheline,
    build: impl FnOnce(Cacheline, *mut Cacheline) -> S,
) -> Option<S> {
    let meta = cxl_read_cacheline_sync(base_cl);
    if meta.d[TYPE_ID_IDX] != S::obj_type_id() {
        log::error!(
            "cxl type mismatch: expected {:x}, found {:x}",
            S::obj_type_id(),
            meta.d[TYPE_ID_IDX]
        );
        return None;
    }
    cxl_write_sync!((base_cl, REF_COUNTER_IDX, meta.d[REF_COUNTER_IDX] + 1));
    Some(build(meta, unsafe { base_cl.add(1) }))
}
