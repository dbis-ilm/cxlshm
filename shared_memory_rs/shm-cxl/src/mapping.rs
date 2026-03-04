use std::fs::OpenOptions;
use std::os::unix::io::IntoRawFd;
use std::path::Path;

use crate::error::{Result, ShmError};
use crate::header::{ALLOCATOR_MAGIC, AllocatorHeader};

/// Owns a mmap'd DAX region.
/// The AllocatorHeader lives at byte offset 0 — always.
///
/// Safety model:
/// - We hold the only Rust reference to this mapping.
/// - The *hardware* may be written by another host at any time.
/// - Never hold a &AllocatorHeader across a yield / sleep if another
///   host might concurrently modify it. Read fields once, store locally.
pub struct ShmRegion {
    ptr: *mut u8,
    len: usize,
}

// We manage this pointer manually. The mapping is process-wide.
unsafe impl Send for ShmRegion {}
unsafe impl Sync for ShmRegion {}

impl ShmRegion {
    /// Open and mmap a DAX device (or any file-backed shared memory).
    ///
    /// `len` must be a multiple of the huge page size (2 MiB for DAX).
    /// Pass `None` to use the device size — requires a seekable fd.
    pub fn open(path: impl AsRef<Path>, len: usize) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.as_ref())?;

        if len < AllocatorHeader::MIN_SIZE {
            return Err(ShmError::GenericError(format!(
                "{len} < {:}",
                AllocatorHeader::MIN_SIZE
            )));
        }

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.into_raw_fd(),
                0,
            )
        };

        if ptr == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            return Err(ShmError::GenericError(err.to_string()));
        }

        Ok(Self {
            ptr: ptr as *mut u8,
            len,
        })
    }

    /// Total size of the mapped region.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Read-only reference to the header.
    ///
    /// SAFETY: caller must ensure no concurrent write is in progress
    /// (i.e., issue an LFENCE / mfence before calling if another host
    /// may have just written). For inspection/debug this is fine.
    pub fn header(&self) -> &AllocatorHeader {
        unsafe { &*(self.ptr as *const AllocatorHeader) }
    }

    /// Mutable reference to the header. Only the initializing host
    /// should hold this. Everyone else goes through header().
    ///
    /// SAFETY: caller guarantees exclusive write access.
    pub unsafe fn header_mut(&mut self) -> &mut AllocatorHeader {
        &mut *(self.ptr as *mut AllocatorHeader)
    }

    /// Raw pointer to a byte offset within the region.
    /// Returns None if offset + size would be out of bounds.
    pub fn ptr_at(&self, offset: u64, size: usize) -> Option<*mut u8> {
        let offset = offset as usize;
        if offset.saturating_add(size) > self.len {
            return None;
        }
        Some(unsafe { self.ptr.add(offset) })
    }

    /// Initialize this region as a fresh allocator.
    /// Writes the header and stamps the magic last.
    ///
    /// Returns Err if already initialized (magic present).
    pub fn init(&mut self, max_bytes: u64) -> Result<()> {
        // Check magic without fence — if it's already there, bail.
        if self.header().is_initialized() {
            return Err(ShmError::GenericError("AlreadyInitialized".to_owned()));
        }

        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let len = self.len as u64;

        let h = unsafe { self.header_mut() };

        // Zero first, then fill.
        unsafe {
            std::ptr::write_bytes(h as *mut AllocatorHeader, 0, 1);
        }

        h.created = now;
        h.creation_size_bytes = len;
        h.used_bytes = 0;
        h.max_bytes = max_bytes.min(len);

        // bitvec / mem layout — caller can override these after init
        // by calling configure_layout(). Defaults: no bitvec, mem starts
        // right after the header.
        let header_size = std::mem::size_of::<AllocatorHeader>() as u64;
        h.start_bitvec = crate::header::ShmOffset::NULL;
        h.bitvec_pages = 0;
        h.start_mem = crate::header::ShmOffset(header_size);

        h.lifetime_allocations = 0;
        h.shm_id_counter = 1; // 0 reserved as "invalid id"

        h.user_data = [crate::header::ShmObj::EMPTY; 5];

        // Flush the whole header to memory before writing magic.
        // Without this, another host may see magic=valid but garbage fields.
        unsafe {
            flush_range(
                h as *mut AllocatorHeader as *mut u8,
                std::mem::size_of::<AllocatorHeader>(),
            );
        }

        // Magic goes last — this is the "commit" that makes the region
        // visible to other hosts as initialized.
        h.magic = ALLOCATOR_MAGIC;
        unsafe {
            flush_range(&h.magic as *const u32 as *mut u8, 4);
            sfence();
        }

        Ok(())
    }

    /// Attach to an already-initialized region. Verifies magic.
    pub fn attach(path: impl AsRef<Path>, len: usize) -> Result<Self> {
        let region = Self::open(path, len)?;
        // Issue a load fence before reading magic — another host may
        // have just written it.
        unsafe { lfence() };
        if !region.header().is_initialized() {
            return Err(ShmError::GenericError("NotInitialized".to_owned()));
        }
        Ok(region)
    }
}

impl Drop for ShmRegion {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

// --- Fence / flush helpers ---
// These belong in a separate module once you expand, but keep them
// here for now so the mapping module is self-contained.

/// CLWB — write-back cache line without invalidating.
/// Use on release path: write field → clflush → sfence.
#[inline]
pub unsafe fn clflush(addr: *const u8) {
    #[cfg(target_arch = "x86_64")]
    std::arch::asm!(
        "clflush [{addr}]",
        addr = in(reg) addr,
        options(nostack, preserves_flags)
    );
}

/// Flush a range of bytes — one CLWB per cache line.
#[inline]
pub unsafe fn flush_range(addr: *mut u8, len: usize) {
    const CACHE_LINE: usize = 64;
    let mut p = addr as usize & !(CACHE_LINE - 1);
    let end = addr as usize + len;
    while p < end {
        clflush(p as *const u8);
        p += CACHE_LINE;
    }
}

/// SFENCE — all prior stores globally visible before any later store.
#[inline]
pub unsafe fn sfence() {
    #[cfg(target_arch = "x86_64")]
    std::arch::asm!("sfence", options(nostack, preserves_flags));
}

/// LFENCE — all prior loads complete before any later load.
#[inline]
pub unsafe fn lfence() {
    #[cfg(target_arch = "x86_64")]
    std::arch::asm!("lfence", options(nostack, preserves_flags));
}
