
// ------------------------------------------------------
// v3
// ------------------------------------------------------

// Represents the context in which objects are created
pub struct CXLSegment {
    // Starting cacheline
    base_cl: *mut Cacheline,

    context: Ctx,
}

impl CXLSegment {
    /// Main entrypoint.
    /// Attach (or create) a `CXLSegment` at the specified location using the given parameters.
    pub fn attach_or_create(_base_cl: *mut Cacheline, _size: usize) -> Option<Self> {
        None
    }

    /// Reserve space for an object whoose size is given by its options.
    /// Creates correct metadata which allows discovery for other participating hosts.
    pub fn reserve_for_cxl_obj(&self, opts: impl CXLSizedObject) {
        let _required_size = opts.required_cachelines(&self.context);
        // Layout:
        // *&base_cl
        // ---
        // Meta: ObjID, Refs, <->, NextFreeCL?
        // ---
        // Config <->
        // ---
        // Object
        // ---
        // *&NextFreeCL
    }
}
