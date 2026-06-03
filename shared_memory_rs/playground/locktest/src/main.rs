use shm_cxl::l0_api::cxl_mutex::CXLMutex;
use shm_cxl::{
    cxl_write,
    l0_api::cxl_mutex::PetersonLock,
    l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline},
    utils::{now_nsec, open_test_cxl_dev, init_n_host_ids},
};
use std::{thread, time};

///
/// This must be run on two hosts at the same time!
///
fn main() {
    let cxl_mem = open_test_cxl_dev();

    let mem = unsafe { (cxl_mem.0 as *mut Cacheline).offset(64) };
    cxl_write!((mem, 0));

    // Acts as a barrier until both participants have agreed on their IDs
    //two_host_sync_barrier(mem);
    let num_hosts=3;
    let myid=init_n_host_ids(mem,Some(num_hosts),Some(10000));

    let l = PetersonLock::init(cxl_mem.0 as *mut Cacheline).unwrap();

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
    let te = (now_nsec() - ts) / (n as u128);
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
