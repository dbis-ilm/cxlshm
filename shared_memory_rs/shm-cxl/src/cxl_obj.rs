use crate::core::{Cacheline, cxl_read_cacheline_sync, cxl_write_cl_sync};
use crate::cxl::Ctx;
use crate::cxl_write_sync;

const TYPE_ID_IDX: usize = 0;
const REF_COUNTER_IDX: usize = 1;
const OBJ_SIZE_CL_IDX: usize = 2;

pub const CUSTOM_FIELD_IDX_START: usize = 3;
pub const CUSTOM_FIELD_IDX_END: usize = 7;

pub const METADATA_SIZE_CL: usize = 1;

// ------------------------------------------------------
// CXLObject trait
// ------------------------------------------------------

pub trait CXLObject {
    /// Object Type ID is a unique per object ID for T.
    /// During recovery or from_cl this is checked to be the expected value.
    fn obj_type_id() -> u64;
    fn is_expected_id_sync(cl_addr: *const Cacheline) -> bool {
        cxl_read_cacheline_sync(cl_addr).d[TYPE_ID_IDX] == Self::obj_type_id()
    }
    /// Panics if given address does not point to the expected object id
    fn ensure_expected_otid_sync(cl_addr: *const Cacheline) {
        Self::is_expected_id_sync(cl_addr).ok_or_else(|| panic!("invalid type id"));
    }

    /// Start of the metadata
    fn base_cl(&self) -> *mut Cacheline;
    /// Returns the first cacheline after the metadata
    fn start_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl().add(METADATA_SIZE_CL) }
    }

    //type Config;

    // Creates Self at `base_cl` without checking if something else was present.
    // Consumes cachelines depening on the given context.
    //fn init(base_cl: *mut Cacheline, ctx: &Ctx, cfg: Self::Config) -> Self;

    // Expects Self to have been created at `base_cl` and attaches to the existing CXLObject.
    //fn from_cl(base_cl: *mut Cacheline, ctx: &Ctx) -> Self;

    // fn new_with_alloc(A: impl Alloc, ctx) -> new()

    // During recover of from_cl this should be validated as well
    //fn checksum()->
}
//impl<O: CXLObject<Config = ()>> dyn O {}

/// Creates the allocation metadata for a newly created data structure.
/// Returns a pointer to the address directly after the metadata.
/// Requires external locking.
pub fn cxl_obj_new<S: CXLObject>(base_cl: *mut Cacheline) -> *mut Cacheline {
    let mut cl = Cacheline::empty();
    cl.d[TYPE_ID_IDX] = S::obj_type_id();
    cl.d[REF_COUNTER_IDX] = 1;
    cxl_write_cl_sync(base_cl, &cl);
    unsafe { base_cl.add(METADATA_SIZE_CL) }
}

///Increments the reference counter resident in shared memory.
/// `build` allows using the unused fields in the `base_cl`.
/// Requires external locking.
pub fn cxl_obj_from_cl_sync<S: CXLObject>(
    base_cl: *mut Cacheline,
    build: impl FnOnce(Cacheline, *mut Cacheline) -> S,
) -> S {
    let meta = cxl_read_cacheline_sync(base_cl);
    if meta.d[TYPE_ID_IDX] != S::obj_type_id() {
        panic!(
            "cxl type mismatch: expected {:x}, found {:x}",
            S::obj_type_id(),
            meta.d[TYPE_ID_IDX],
        );
    }
    cxl_write_sync!((base_cl, REF_COUNTER_IDX, meta.d[REF_COUNTER_IDX] + 1));
    build(meta, unsafe { base_cl.add(METADATA_SIZE_CL) })
}

/// Decrements the reference counter resident in shared memory.
/// Returns `true` when this was the last reference, meaning the caller owns
/// the backing memory and should free it and zero the metadata.
/// Requires external locking.
pub fn cxl_obj_drop<S: CXLObject>(base_cl: *mut Cacheline) -> bool {
    let refs = cxl_read_cacheline_sync(base_cl).d[REF_COUNTER_IDX];
    // <= 1 covers both the normal last handle and an unbalanced drop: zeroing
    // the counter here would hand the same allocation to the allocator twice.
    if refs <= 1 {
        return true;
    }
    cxl_write_sync!((base_cl, REF_COUNTER_IDX, refs - 1));
    false
}

// ------------------------------------------------------
// CXLSizedObject trait
// ------------------------------------------------------

/// A trait that allows calcuation of the actual size of a CXL resident data structure.
/// Copy + Clone are here to enforece that state for CXL objects actually resides in CXL shared memory
/// and not in the struct itself.
pub trait CXLConstantSizedObject: CXLObject {
    /// Cachelines reserved for this type's slot in the segment layout.
    fn required_cachelines(ctx: &Ctx) -> usize;
    fn required_bytes(ctx: &Ctx) -> usize {
        Self::required_cachelines(ctx) * 64
    }

    fn cxl_sized_obj_get_size_cl(&self) -> usize {
        // TODO maybe just a plain read? This shouldnt change during runtime?
        // But it happens maybe once during lifetime so maybe ok to have it as a remote read?
        cxl_read_cacheline_sync(self.base_cl()).d[OBJ_SIZE_CL_IDX] as usize
    }

    fn next_cl(&self) -> *mut Cacheline {
        let size_in_cl = self.cxl_sized_obj_get_size_cl();
        unsafe { self.base_cl().add(size_in_cl) }
    }

    fn meta_size(&self, base_cl: *mut Cacheline) -> usize {
        self.next_cl() as usize - base_cl as usize
    }
    fn meta_size_cl(&self, base_cl: *mut Cacheline) -> usize {
        self.meta_size(base_cl) / size_of::<Cacheline>()
    }

    /*
    fn new(alloc: Arc<impl Allocator>, ctx: &Ctx) -> Self
    where
        Self: Sized,
    {
        let mem_layout = Layout::from_size_align(Self::required_bytes(&ctx), 64).unwrap();
        let mem = alloc.allocate(mem_layout).unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        CXLObject::init(base_cl, ctx)
    }
    */
}

/// Creates the allocation metadata for a newly created data structure.
/// Expects the object size to be constant during lifetime.
/// Returns a pointer to the address directly after the metadata.
/// Requires external locking.
pub fn cxl_sized_obj_new<S: CXLConstantSizedObject>(
    base_cl: *mut Cacheline,
    ctx: &Ctx,
) -> *mut Cacheline {
    let mut cl = Cacheline::empty();
    cl.d[TYPE_ID_IDX] = S::obj_type_id();
    cl.d[REF_COUNTER_IDX] = 1;
    cl.d[OBJ_SIZE_CL_IDX] = S::required_cachelines(ctx) as u64;
    cxl_write_cl_sync(base_cl, &cl);
    unsafe { base_cl.add(METADATA_SIZE_CL) }
}
