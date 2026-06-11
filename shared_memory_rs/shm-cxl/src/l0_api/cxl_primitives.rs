/// Primitives used to interact with CXL shared memory.
///

/// Should be created from a pointer created from mmap.
///
/// Once a cacheline is loaded even when just the first byte was accessed the whole line should be present in the cache.
/// So its safe to access any byte when any load has fetched only parts of the line.
#[repr(C, align(64))]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Cacheline {
    pub d: [u64; 8],
}

impl Cacheline {
    pub fn from_b0(b0: u64) -> Self {
        Cacheline { d: [b0,0,0,0,0,0,0,0]
        }
    }
    pub fn empty() -> Self {
        Cacheline { d: [0,0,0,0,0,0,0,0] }
    }

    pub fn print_hex(c: *mut Cacheline) {
        print!("{c:p}: ");
        let v = unsafe { c.as_ref().unwrap() };
        for i in 0..8 {
            print!("{:#010x} ", v.d[i]);
        }
        println!("");
    }
}

/// Primitives to read and write CXL shared memory.
/// Using them guarantess cache bypassing behavouir.
///

/// Naive u64 -> CXL reads/writes a full cacheline!
#[inline]
pub fn cxl_read_cacheline(addr: *const Cacheline) -> Cacheline {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("lfence", options(nostack, preserves_flags));
        Cacheline { d: (*addr).d }
    }
}

/// `ptr` must be a Cacheline!
/// Example usage:
/// `
/// cxl_write!(
///    (ptr_a, 1),                      // single write, default index 0
///    (ptr_b, 3, 42),                  // single write, explicit index
///    ptr_c => [(0, 1), (3, 42)]       // cacheline group (i, v), one flush
/// );
/// `
///
/// Writing to memory backed by CXL shared memory and guaranteeing that data is
/// propagated as soon as possible and local caches dont retain stale data
/// is ensured when using this macro.
///
/// MOV + CLFLUSHOPT + MFENCE
///
/// This macro allows batching stores if possible.
///
///Further ideas:
/// group by cacheline, only append flush when leaving a cacheline boundary
#[macro_export]
macro_rules! cxl_write {
    // base case that issues the MFENCE after all MOV + CLFLUSH groups
    ( $( $item:tt ),* ) => {
        unsafe {
            $( cxl_write!(@item $item); )*
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!("mfence", options(nostack, preserves_flags));
        }
    };

    // cacheline group: ptr => [(index, value), ...]
    (@item ($ptr:expr => [ $( ($i:expr, $val:expr) ),* ])) => {
        $(
            (*$ptr).d[$i] = $val as u64;
        )*
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) $ptr,
            options(nostack, preserves_flags)
        );
    };

    // convenience with default u64 index 0: (ptr, val)
    (@item ($ptr:expr, $val:expr)) => {
        cxl_write!(@item ($ptr => [(0, $val)]));
    };

    // write val at idx at addr ptr
    (@item ($ptr:expr, $idx:expr, $val:expr)) => {
        cxl_write!(@item ($ptr => [($idx, $val)]));
    };
}

/// Writes the given cacheline `cl` to `addr`
#[inline]
pub fn cxl_write_cl(addr: *mut Cacheline, cl: &Cacheline) {
    cxl_write!((addr => [
        (0, cl.d[0]), (1, cl.d[1]), (2, cl.d[2]), (3, cl.d[3]),
        (4, cl.d[4]), (5, cl.d[5]), (6, cl.d[6]), (7, cl.d[7])
    ]));
}

/// Sets each u64 of the indicated Cacheline to v
#[inline]
pub fn cl_set(addr: *mut Cacheline, v: u64) {
    cxl_write!((addr => [
            (0, v),
            (1, v),
            (2, v),
            (3, v),
            (4, v),
            (5, v),
            (6, v),
            (7, v)
    ]));
}

/// Sets the whole Cacheline to zero
#[inline]
pub fn cl_set_zero(addr: *mut Cacheline) {
    cl_set(addr, 0)
}

pub trait CXLSharedState {
    /// Returns amount of Cacheline are required for the static version
    /// 0 -> indicate that this struct cant be used as static variant
    fn required_cxl_shared_state_cachelines_static() -> usize;
    /// Returns how many Cachelines this structure requires when used with dynamic size
    fn required_cxl_shared_state_cachelines(&self) -> usize;
}
