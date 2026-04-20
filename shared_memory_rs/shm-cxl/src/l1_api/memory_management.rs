use crate::cxl_write;
use crate::l0_api::mutex::{CXLMutex, PetersonLock};
use crate::l0_api::primitives::Cacheline;
use crate::l1_api::mm_alloc_cxl_llfree::{CXLLocalAlloc, CXLSharedAlloc};
use crate::l1_api::mm_alloc_os::OsAlloc;
use allocator_api2::alloc::Allocator;
use anyhow::Result;
use anyhow::anyhow;
use bitflags::bitflags;
use std::alloc::Layout;
use std::os::fd::RawFd;
use std::ptr::NonNull;

/// A memory object represents an allocation made using this library.
/// The Cacheline immediatly preceeding the returned address contains metadata about this object.
///
/// In case this points to CXL memory the cacheline pointed to by addr contains a global view of the metadata
pub struct MemoryObject {
    // Location from the perspective of the current process. Never store this raw pointer anywhere!
    addr: NonNull<[u8]>,
    // Metadata
    owner: PeerID,
    kind: MemProviderType,
    layout: Layout, // Size and aligment of this memory block
}

impl MemoryObject {
    pub fn update(&self) {
        // Persist changes to metadata
        let meta = self.addr.as_ptr() as *mut Cacheline;
        match self.kind {
            MemProviderType::OS => {
                // Nothing needs to be done
            }
            MemProviderType::CXL => {
                // Maybe we should read once again?
                // Maybe we should check he ownership?
                cxl_write!(
                    (meta, 8, self.owner.host),
                    (meta, 16, self.owner.proc)
                );
            }
            MemProviderType::ACCEL => {}
        }
    }
}

/// This structure is used to coordinate memory allocations made using this library
/// across different devices that expose memory allocation capabilites.
///
/// TODO cxl and accel should be a list for each device?
pub struct MemoryManager {
    os_alloc: Box<dyn Allocator>,
    cxl_alloc: Box<dyn Allocator>,   // TODO this could be a vec?
    accel_alloc: Box<dyn Allocator>, // TODO this could be a vec?
}

pub enum MemProviderType {
    OS,
    CXL,
    ACCEL,
}

/// Represents a memory provider which will be mmap'd into this process address space.
/// Thus `file_descriptor` must be compatible with mmap.
pub struct MemProvider {
    kind: MemProviderType,
    file_descriptor: RawFd,
    size: usize,
    mmap_flags: i32,
}

impl MemProvider {
    pub fn cxl(fd: RawFd, size: usize) -> Self {
        MemProvider {
            kind: MemProviderType::CXL,
            file_descriptor: fd,
            size,
            mmap_flags: 0,
        }
    }
    pub fn accel(fd: RawFd, size: usize) -> Self {
        MemProvider {
            kind: MemProviderType::ACCEL,
            file_descriptor: fd,
            size,
            mmap_flags: 0,
        }
    }
}

bitflags! {
    /// These values are not stable so dont store them! They are intended to be used directly.
    pub struct Flags: u32 {
        // From Where to make the allocation
        const LOCATION_OS = 1;
        const LOCATION_CXL = 1 << 1;
        const LOCATION_ACCEL = 1 << 2;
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

impl MemoryManager {
    /// Entrypoint of this library.
    pub fn mm_init(provider: Vec<MemProvider>) -> Result<Self> {
        // TODO this should create a MemoryManager

        // LOCAL mem handling
        // Is there actually anythig we need to do?
        let os_alloc = OsAlloc::create();
        let box_os_alloc = Box::new(os_alloc);
        let mut box_cxl_alloc: Box<dyn Allocator> = Box::new(os_alloc);
        let box_accel_alloc = Box::new(os_alloc);

        let mut result = vec![];

        for p in provider {
            if p.size < 2097152 {
                return Err(anyhow!(format!("{} < {}", p.size, 2097152)));
            }

            let mapping_flags = libc::MAP_SHARED | p.mmap_flags;

            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    p.size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    mapping_flags,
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
                MemProviderType::CXL => {
                    box_cxl_alloc =
                        CXLLocalAlloc::create(ptr as *mut u8, p.size, true, os_alloc, None)
                            .unwrap();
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

        Ok(Self {
            os_alloc: box_os_alloc,
            cxl_alloc: box_cxl_alloc,
            accel_alloc: box_accel_alloc,
        })
    }

    /// Ownership: The calling process gets implicit ownership of the allocation
    pub fn mm_malloc(&self, layout: Layout, flags: Flags) -> MemoryObject {
        let mut mem_kind = MemProviderType::OS;
        let res = if flags.contains(Flags::LOCATION_CXL) {
            mem_kind = MemProviderType::CXL;
            self.cxl_alloc.allocate(layout).unwrap()
        } else if flags.contains(Flags::LOCATION_ACCEL) {
            mem_kind = MemProviderType::ACCEL;
            self.accel_alloc.allocate(layout).unwrap()
        } else {
            self.os_alloc.allocate(layout).unwrap()
        };

        MemoryObject {
            addr: res,
            layout,
            owner: PeerID::this(),
            kind: mem_kind,
        }
    }

    pub fn mm_free(&self, obj: &MemoryObject) {
        match obj.kind {
            MemProviderType::OS => {
                unsafe { self.os_alloc.deallocate(obj.addr.cast(), obj.layout) };
            }
            MemProviderType::CXL => {
                unsafe { self.cxl_alloc.deallocate(obj.addr.cast(), obj.layout) };
            }
            MemProviderType::ACCEL => {
                unsafe { self.accel_alloc.deallocate(obj.addr.cast(), obj.layout) };
            }
        }
    }

    /// Copies the given memory range to the indicated target
    pub fn mm_copy(&self, _source_obj: &MemoryObject, _destination_obj: &MemoryObject) {
        // Depending on the destnation object we gotta choose a fitting write method
        unimplemented!()
    }

    /// Sets the ownership of an allocation
    pub fn mm_set_owner(&self, obj: &mut MemoryObject, owner: PeerID) {
        obj.owner = owner;
        obj.update();
    }
}
