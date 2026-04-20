use shm_cxl::l0_api::mutex::CXLMutex;
use shm_cxl::{
    cxl_write,
    l0_api::mutex::PetersonLock,
    l0_api::primitives::{Cacheline, cxl_read_cacheline},
    utils::{now_nsec, open_cxl_dev, two_host_sync},
};
use std::{thread, time};

fn main() {
    let dev = "/dev/dax0.0";
    let size = 4 * 1024 * 1024;
    let region = match open_cxl_dev(dev, size) {
        Ok(v) => v,
        Err(e) => panic!("ShmRegion::open failed with {e}"),
    };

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
