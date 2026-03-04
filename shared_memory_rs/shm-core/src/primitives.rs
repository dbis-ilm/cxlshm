/// Primitives used to interact with CXL shared memory.
///
///

#[repr(align(64))]
pub struct CXLCacheline {
    v0: u64,
    v1: u64,
    v2: u64,
    v3: u64,
    v4: u64,
    v5: u64,
    v6: u64,
    v7: u64,
}

/// Primitives to read and write CXL shared memory.
/// Using them guarantess cache bypassing behavouir.
///
///

/// Naive u64 -> CXL reads/writes a full cacheline!
#[inline]
pub fn cxl_read_b1(addr: *const CXLCacheline) -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        std::arch::asm!("lfence", options(nostack, preserves_flags));
    }
    return unsafe { (*(addr as *const CXLCacheline)).v0 };
}

#[inline]
pub fn cxl_write_b1(addr: *mut CXLCacheline, d: u64) {
    unsafe {
        (*addr).v0 = d;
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
