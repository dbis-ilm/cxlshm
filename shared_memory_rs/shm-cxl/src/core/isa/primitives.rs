use crate::core::Cacheline;

// Call a flush on the given address to ensure data is written to the backing memory
#[inline]
pub fn flush(ptr: *mut Cacheline) {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe {
            std::arch::asm!(
                "clwb [{ptr}]",
                ptr = in(reg) ptr,
                options(nostack, preserves_flags)
            );
        }
    }
}

// Call an invalidate to ensure data currently present in caches will be loaded from the backing memory on next access
#[inline]
pub fn invalidate(ptr: *mut Cacheline) {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe {
            std::arch::asm!(
                "clflushopt [{ptr}]",
                ptr = in(reg) ptr,
                options(nostack, preserves_flags)
            );
        }
    }
}

// Fence
#[inline]
pub fn load_fence() {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe {
            std::arch::asm!("lfence", options(nostack, preserves_flags));
        }
    }
}
#[inline]
pub fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe {
            std::arch::asm!("sfence", options(nostack, preserves_flags));
        }
    }
}

// range variants

pub fn range_flush(ptr: *mut Cacheline, len: usize) {
    for i in 0..len {
        flush(unsafe { ptr.add(i) });
    }
}
pub fn range_invalidate(ptr: *mut Cacheline, len: usize) {
    for i in 0..len {
        invalidate(unsafe { ptr.add(i) });
    }
}


//

/// `ptr` must be a `*mut Cacheline`!
/// Example usage:
/// `
/// cxl_write!(
///    (ptr_a, 1),                      // single write, default index 0
///    (ptr_b, 3, 42),                  // single write, explicit index
///    (ptr_c => [(0, 1), (3, 42)])       // cacheline group (i, v), one flush
/// );
/// `
///
/// Writing to memory backed by CXL shared memory and guaranteeing that data is
/// propagated as soon as possible and local caches dont retain stale data
/// is ensured when using this macro.
///
/// MOV + CLWB
///
/// This macro allows batching stores if possible.
#[macro_export]
macro_rules! cxl_write_flush {
    // base case that issues the MFENCE after all MOV + CLFLUSH groups
    ( $( $item:tt ),* ) => {
        unsafe {
            $( cxl_write_flush!(@item $item); )*
        }
    };

    // cacheline group: ptr => [(index, value), ...]
    (@item ($ptr:expr => [ $( ($i:expr, $val:expr) ),* ])) => {
        $(
            (*$ptr).d[$i] = $val as u64;
        )*
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clwb [{addr}]",
            addr = in(reg) $ptr,
            options(nostack, preserves_flags)
        );
    };

    // convenience with default u64 index 0: (ptr, val)
    (@item ($ptr:expr, $val:expr)) => {
        cxl_write_flush!(@item ($ptr => [(0, $val)]));
    };

    // write val at idx at addr ptr
    (@item ($ptr:expr, $idx:expr, $val:expr)) => {
        cxl_write_flush!(@item ($ptr => [($idx, $val)]));
    };
}
