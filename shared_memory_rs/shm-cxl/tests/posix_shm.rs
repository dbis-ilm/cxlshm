use crate::memory_management::MemProvider;
use anyhow::Result;
use anyhow::anyhow;
use libc::O_CREAT;
use libc::O_EXCL;
use libc::shm_open;
use shm_cxl::utils::CXLRegion;
use shm_cxl::{
    cxl_write,
    l0_api::{
        mutex::{Mutex, PetersonLock},
        primitives::{Cacheline, cxl_read_cacheline},
    },
    l1_api::memory_management,
    utils::{now_nsec, two_host_sync},
};
use std::ffi::CString;
use std::ops::Deref;
use std::{os::fd::RawFd, thread, time};

// Uses POSIX SHM functionality for tests
fn posix_shm_open(path: &str) -> Result<RawFd> {
    let c_path = CString::new(path)?;
    let fd = unsafe { shm_open(c_path.as_ptr(), O_CREAT | O_EXCL) };
    if fd == -1 {
        return Err(anyhow!(std::io::Error::last_os_error()));
    }
    Ok(fd as RawFd)
}

#[test]
fn mutex() {
    let dev = "/shm_cxl_test_mutex";
    let size = 4 * 1024 * 1024;

    let fd = posix_shm_open(dev).unwrap();

    let all_ptr = memory_management::mm_init(vec![MemProvider::cxl(fd, size)]).unwrap();

    let ptr = all_ptr.first().unwrap().clone();

    let region = CXLRegion::new(ptr as *mut Cacheline, size);

    let base = region.region_start_addr();

    let mem = unsafe { (base as *mut Cacheline).offset(64) };
    cxl_write!((mem, 0));

    // Acts as a barrier until both participants have agreed on their IDs
    let id = two_host_sync(&region);

    let mut l = PetersonLock::init(base as *mut Cacheline, id).unwrap();

    let n: usize = 100;
    let mut steps = vec![0; n / 2];

    // Bench
    let ts = now_nsec();
    for i in 0..n / 2 {
        l.lock();

        steps[i] = cxl_read_cacheline(mem).d[0];
        cxl_write!((mem, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / 100;
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    thread::sleep(time::Duration::from_millis(10));
    let final_step = cxl_read_cacheline(mem).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}
