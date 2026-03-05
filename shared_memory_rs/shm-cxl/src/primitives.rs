/// Primitives used to interact with CXL shared memory.
///
///

/// Should be created from a pointer created from mmap.
///
/// Once a cacheline is loaded even when just the first byte was accessed the whole line should be present in the cache.
/// So its safe to access any byte when any load has fetched only parts of the line.
#[repr(align(64))]
pub struct Cacheline {
    pub d: [u64; 8],
}

/// Primitives to read and write CXL shared memory.
/// Using them guarantess cache bypassing behavouir.
///

/// Naive u64 -> CXL reads/writes a full cacheline!
#[inline]
pub fn cxl_read_u64_0(addr: *const Cacheline) -> u64 {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("lfence", options(nostack, preserves_flags));
        (*addr).d[0]
    }
}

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

#[inline]
pub fn cxl_write_u64_0(addr: *mut Cacheline, d: u64) {
    unsafe {
        (*addr).d[0] = d;
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mfence", options(nostack, preserves_flags));
    }
}

// TODO can we make this not be a clone?
#[inline]
pub fn cxl_write_cacheline(addr: *mut Cacheline, v: Cacheline) {
    unsafe {
        (*addr).d[0] = v.d[0];
        (*addr).d[1] = v.d[1];
        (*addr).d[2] = v.d[2];
        (*addr).d[3] = v.d[3];

        (*addr).d[4] = v.d[4];
        (*addr).d[5] = v.d[5];
        (*addr).d[6] = v.d[6];
        (*addr).d[7] = v.d[7];
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mfence", options(nostack, preserves_flags));
    }
}
