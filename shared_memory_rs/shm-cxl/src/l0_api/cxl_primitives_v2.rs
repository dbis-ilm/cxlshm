use crate::l0_api::cxl_primitives::Cacheline;

// Call a flush on the given address to ensure data is written to the backing memory
#[inline]
pub fn flush(ptr: *mut Cacheline) {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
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
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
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
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::asm!("lfence", options(nostack, preserves_flags));
        }
    }
}
#[inline]
pub fn store_fence() {
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::asm!("sfence", options(nostack, preserves_flags));
        }
    }
}

// sync
#[inline]
pub fn flush_sync(ptr: *mut Cacheline) {
    flush(ptr);
    store_fence(); // TODO not sure if this is correct?
}
#[inline]
pub fn invalidate_sync(ptr: *mut Cacheline) {
    invalidate(ptr);
    load_fence();
}

// range variants

pub fn range_flush_sync(ptr: *mut Cacheline, len: size) {
    for i in len {
        flush(unsafe { ptr.add(i) });
    }
}
pub fn range_flush_sync(ptr: *mut Cacheline, len: size) {
    for i in len {
        invalidate(unsafe { ptr.add(i) });
    }
}

pub fn range_flush_sync(ptr: *mut Cacheline, len: size) {
    for i in len {
        flush(unsafe { ptr.add(i) });
    }
    store_fence();
}

pub fn range_invalidate_sync(ptr: *mut Cacheline, len: size) {
    for i in len {
        flush(unsafe { ptr.add(i) });
    }
    store_fence();
}
