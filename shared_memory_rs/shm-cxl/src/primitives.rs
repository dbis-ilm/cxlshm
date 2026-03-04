/// Primitives used to interact with CXL shared memory.
///
///

/// Should be created from a pointer created from mmap.
#[repr(align(64))]
pub struct Cacheline {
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

/// Naive u64 -> CXL reads/writes a full cacheline!
#[inline]
pub fn cxl_read_b1(addr: *const Cacheline) -> u64 {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "clflushopt [{addr}]",
            addr = in(reg) addr,
            options(nostack, preserves_flags)
        );
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("lfence", options(nostack, preserves_flags));
        (*addr).v0
    }
}

#[inline]
pub fn cxl_write_b1(addr: *mut Cacheline, d: u64) {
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
