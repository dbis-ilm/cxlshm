use shm_cxl::{
    mutex::{DekkersLock, Mutex},
    primitives::{Cacheline, cxl_read_b1, cxl_write_b1},
    utils::{open_cxl_dev, two_host_sync},
};
use std::time::SystemTime;
use std::{thread, time};

fn main() {
    let dev = "/dev/dax0.0";
    let size = 4 * 1024 * 1024;
    let region = match open_cxl_dev(dev, size) {
        Ok(v) => v,
        Err(e) => panic!("ShmRegion::open failed with {e}"),
    };

    let base = region.region_start_addr();

    let id = two_host_sync(region);

    let mut l = DekkersLock::init(base as *mut Cacheline, id).unwrap();

    let n: usize = 100;
    let mut steps = vec![0; n / 2];

    let mem = unsafe { (base as *mut Cacheline).offset(64) };
    cxl_write_b1(mem, id as u64);
    while cxl_read_b1(mem) == 1 {}

    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    for i in 0..n / 2 {
        l.lock();

        steps[i] = cxl_read_b1(mem);
        cxl_write_b1(mem, steps[i] + 1);

        l.unlock();
    }
    let te = (SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        - ts)
        / 100;
    println!("Finished in {te}ns/step");

    thread::sleep(time::Duration::from_millis(10));
    let final_step = cxl_read_b1(mem);

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}
