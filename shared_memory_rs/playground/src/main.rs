use shm_core::{
    mapping::ShmRegion,
    mutex::{CXLMutex, DekkersLock},
    primitives::{CXLCacheline, cxl_read_b1, cxl_write_b1},
};
use std::time::SystemTime;
use std::{thread, time};

fn main() {
    let id = 0;

    let dev = "/dev/dax0.0";
    let size = 4 * 1024 * 1024;
    let region = match ShmRegion::open(dev, size) {
        Ok(v) => v,
        Err(e) => panic!("ShmRegion::open failed with {e}"),
    };

    let base = region.ptr_at(0, 0).unwrap();

    let l = DekkersLock::init(base as *mut CXLCacheline, id);

    let N: usize = 100;
    let mut steps = vec![0; N / 2];

    let mem = unsafe { (base as *mut CXLCacheline).offset(64) };
    cxl_write_b1(mem, id as u64);
    while (cxl_read_b1(mem) == 1) {}

    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos(); // u128

    for i in 0..N / 2 {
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

    for i in steps {
        print!("{:?} ", i);
    }
    println!("");

    if final_step != N as u64 {
        println!("Error {final_step} != {N}");
    }
}
