use crate::header::AllocatorHeader;
use crate::l0_api::primitives::Cacheline;
use crate::l0_api::primitives::cxl_read_cacheline;
use crate::{ShmError, cxl_write};
use std::fs::OpenOptions;
use std::os::fd::IntoRawFd;
use std::path::Path;
use std::time::SystemTime;

pub fn open_test_cxl_dev() -> (*mut u8, usize) {
    let dev = "/dev/dax0.0";
    let size = 4 * 1024 * 1024;
    let region = match open_cxl_dev(dev, size) {
        Ok(v) => v,
        Err(e) => panic!("ShmRegion::open failed with {e}"),
    };

    let base = region.region_start_addr();

    (base, size)
}

///Open the given path and mmap it as MAP_SHARED.
/// Size must be multiple of 2MB in most circumstances.
pub fn open_cxl_dev(
    path: impl AsRef<Path>,
    len: usize,
) -> Result<CXLRegion, Box<dyn std::error::Error>> {
    // IDEA we could also give the option to use shm_open on macos?
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path.as_ref())?;
    //
    if len < AllocatorHeader::MIN_SIZE {
        return Err(
            ShmError::GenericError(format!("{len} < {:}", AllocatorHeader::MIN_SIZE)).into(),
        );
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
        return Err(ShmError::GenericError(std::io::Error::last_os_error().to_string()).into());
    }

    Ok(CXLRegion {
        base_addr: ptr as *mut Cacheline,
        len,
    })
}

#[derive(Debug)]
pub struct CXLRegion {
    base_addr: *mut Cacheline,
    len: usize,
}
/// Pointers within CXLRegions are created via calls to mmap so it should be safe to send them across threads.
unsafe impl Send for CXLRegion {}
unsafe impl Sync for CXLRegion {}

impl CXLRegion {
    pub fn new(base_addr: *mut Cacheline, len: usize) -> Self {
        CXLRegion { base_addr, len }
    }

    ///
    pub fn region_size(&self) -> usize {
        self.len
    }

    ///
    pub fn region_start_addr(&self) -> *mut u8 {
        self.base_addr as *mut u8
    }
}

///Uses CXL shared memory to coordinate IDs with another host using the same function
pub fn two_host_sync(p: &CXLRegion) -> usize {
    let mut who_am_i: usize = 0; // global for ease of use
    let mut s = now_nsec(); // used as random starting point
    s += who_am_i as u128 * 1000;
    if s == 0 {
        s = 1; // don't use 0
    }
    print!("Waiting for sync... (Token {s})\n");

    // We need three cachelines
    let mem_cl0 = p.base_addr;
    let mem_cl1 = unsafe { p.base_addr.offset(1) };
    let mem_cl2 = unsafe { p.base_addr.offset(2) };

    cxl_write!((mem_cl1, 0), (mem_cl2, 0), (mem_cl0, s as u64));

    let mut t = cxl_read_cacheline(mem_cl0).d[0];
    // Wait until "other" changes the value
    while t == s as u64 {
        t = cxl_read_cacheline(mem_cl0).d[0];
    }

    // Now we know who "we" are
    if t != 0 {
        // write 0 to release the "other"
        cxl_write!((mem_cl0, 0));
        who_am_i = 0;
    } else {
        who_am_i = 1;
    }
    print!("Synced: i am > {who_am_i} < (t = {t})\n");

    // Set "our" cacheline to 1
    if who_am_i == 1 {
        cxl_write!((mem_cl1, 1));
    } else {
        cxl_write!((mem_cl2, 1));
    }

    // Wait until "other" is also 1
    while cxl_read_cacheline(mem_cl1).d[0] & cxl_read_cacheline(mem_cl2).d[0] != 1 {}

    print!("Sync complete\n");

    return who_am_i;
}

pub fn now_nsec() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}
