use allocator_api2::alloc::Allocator;
use anyhow::Result;
use anyhow::anyhow;
use bitflags::bitflags;
use std::alloc::Layout;
use std::os::fd::RawFd;

/// A memory object represents an allocation made using this library.
/// The Cacheline immediatly preceeding the returned address contains metadata about this object.
pub struct MemoryObject {
    // Location from the perspective of the current process. Never store this raw pointer anywhere!
    addr: *mut u8, // TODO could be a [u8]
    // Metadata
    size: usize,
    owner: PeerID,
    kind: MemProviderType,
}

/// This structure is used to coordinate memory allocations made using this library
/// across different devices that expose memory allocation capabilites.
///
/// TODO cxl and accel should be a list for each device.
pub struct MemoryManager<'a> {
    os_alloc: &'a dyn Allocator,
    cxl_alloc: &'a dyn Allocator,
    accel_alloc: &'a dyn Allocator,
}

pub enum MemProviderType {
    OS,
    CXL,
    ACCEL,
    POSIXSHM,
}

/// Represents a memory provider which will be mmap'd into this process address space.
/// Thus `file_descriptor` must be compatible with mmap.
pub struct MemProvider {
    kind: MemProviderType,
    file_descriptor: RawFd,
    size: usize,
}

impl MemProvider {
    pub fn cxl(fd: RawFd, size: usize) -> Self {
        MemProvider{
            kind: MemProviderType::CXL,
            file_descriptor: fd,
            size
        }
    }
}

/// Entrypoint of this library.
pub fn mm_init(provider: Vec<MemProvider>) -> Result<Vec<*mut u8>> {
    // TODO this should create a MemoryManager

    // LOCAL mem handling
    // Is there actually anythig we need to do?

    let mut result = vec![];

    for p in provider {
        if p.size < 2097152 {
            return Err(anyhow!(format!("{} < {}", p.size, 2097152)));
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                p.size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                p.file_descriptor,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(anyhow!(std::io::Error::last_os_error()));
        }

        match p.kind {
            MemProviderType::OS => {
                // TODO
            }
            MemProviderType::POSIXSHM => {
                // TODO
                // should maybe use MAP_SYNC here?
            }
            MemProviderType::CXL => {
                // TODO
            }
            MemProviderType::ACCEL => {
                // TODO
            }
        }

        result.push(ptr as *mut u8);
    }
    // CXL shared mem handling
    // DAX? -> mmap CXL
    // let mut zone = mmap::Mapping::anon(0x1000_0000_0000, FRAMES, false, false).unwrap();
    //CXLSharedAlloc(zone)

    Ok(result)
}

bitflags! {
    /// These values are not stable so dont store them! They are intended to be used directly.
    pub struct Flags: u32 {
        // From Where to make the allocation
        const LOCATION_OS = 1;
        const LOCATION_POSIX = 1 << 1;
        const LOCATION_CXL = 1 << 2;
        const LOCATION_ACCEL = 1 << 3;
        // If the memory is intended to be cachable or not
        const HINT_CACHEABLE = 1 << 10;
        const HINT_UNCACHEABLE = 1 << 11;
        // If the memory might retain its values across process restarts
        const HINT_VOLATILE= 1 << 12;
        const HINT_NONVOLATILE = 1 << 13;
    }
}

/// Used to represent ownership of non local memory allocations.
pub struct PeerID {
    host: usize,
    proc: usize,
}

impl PeerID {
    pub fn this() -> Self {
        PeerID { host: 0, proc: 0 }
    }
}

impl<'a> MemoryManager<'a> {

    /// Ownership: The calling process gets implicit ownership of the allocation
    pub fn mm_malloc(&self, size: usize, flags: Flags) -> MemoryObject {

        let res = if flags.contains(Flags::LOCATION_POSIX) {
            self.os_alloc.allocate(Layout::from_size_align(size, 64).unwrap()).unwrap()
        } else if flags.contains(Flags::LOCATION_CXL) {
            self.cxl_alloc.allocate(Layout::from_size_align(size, 64).unwrap()).unwrap()
        } else if flags.contains(Flags::LOCATION_ACCEL) {
            self.accel_alloc.allocate(Layout::from_size_align(size, 64).unwrap()).unwrap()
        } else {
            // Default is OS
            self.os_alloc.allocate(Layout::from_size_align(size, 64).unwrap()).unwrap()
        };

        // Convert first 64b to metadata

        MemoryObject {
            addr: res.as_mut_ptr(),
            kind: MemProviderType::OS,
            size: 0,
            owner: PeerID::this(),
        }
    }

    pub fn mm_free(&self, obj: &MemoryObject) {
        // Depending on the allocation source we need to treat free calls differently
        //
        // LOCAL mem
        //
        // CXL
        //
        // ACCEL
    }

    /// Copies the given memory range to the indicated target
    pub fn mm_copy(&self, source: &MemoryObject, destination: *mut usize) {}

    /// Sets the ownership of an allocation
    pub fn mm_set_owner(&self, addr: &MemoryObject, owner: PeerID) {
        // TODO Only change ownership when MemoryObject can be shared?
    }

}
