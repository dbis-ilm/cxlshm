use shm_cxl::l0_api::cxl_primitives::CXLSharedState;
use shm_cxl::l0_api::cxl_primitives::Cacheline;
use shm_cxl::l0_api::host::MAX_HOSTS;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::l1_api::mm_alloc_os::OSAlloc;
use shm_cxl::l1_api::pipe::NamedPipes;
use std::{env, thread, time};

use shm_cxl::utils::{init_n_host_ids, now_nsec, open_test_cxl_dev};

//use rand::{distributions::Uniform, Rng};
use rand;

fn main() {
    let mut it = env::args().skip(1);
    let mut num_hosts: Option<u16> = Some(3);
    let mut fname: String;
    while let Some(a) = it.next() {
        if let Some(r) = a.strip_prefix("num_hosts=") {
            num_hosts = Some(r.to_string().parse::<u16>().unwrap());
            println!("using num_hosts={num_hosts:?}");
        } else {
            fname = a;
        }
    }

    let my_array: [u64; 8] = rand::random();

    let (dev, size) = open_test_cxl_dev();
    let myid = init_n_host_ids(dev, num_hosts, Some(5000));
    thread::sleep(time::Duration::from_millis(50*(myid as u64)));

    let os_alloc = OSAlloc::create();

    let persist: PersistantDataStructs;
    if myid == 0 {
        persist = PersistantDataStructs::init(dev, size, os_alloc);
    } else {
        persist = PersistantDataStructs::from_cl(dev, os_alloc);
    }

    let named_pipes = persist.named_pipes;
    let barrier=persist.barrier;

    println!("init done");

    thread::sleep(time::Duration::from_millis(1000+5*(myid as u64)));
    println!("done sleeping");
    barrier.waitfor(3);

    let mut threads = vec![];
    for c in [1, 23] {
        //spawn thread + ping pong
        threads.push(thread::spawn(move || {
            // CASE A (static shm_cxl::Communication::get_or_create....
            //let mut myc = shm_cxl::Communication::get_or_create_pipe(c).unwrap()

            //Case B
            let mut myc = named_pipes.get_or_create_pipe(c).unwrap();

            for n in 0..64 {
                myc.try_push(&Cacheline::from_b0(c + n)).unwrap();
                let r = myc.try_pop().unwrap();
                assert_eq!(c + n, r.d[0]);
            }
            for n in 0..64 {
                loop {
                    if myc.try_push(&Cacheline::from_b0(c + n)).is_ok() {
                        break;
                    }
                }
                let r = loop {
                    match myc.try_pop() {
                        Ok(cl) => break cl,
                        Err(_) => continue,
                    }
                };
                assert_eq!(c + n, r.d[0]);
            }
        }));
        //thread::sleep(time::Duration::from_millis(100));
    }

    for i in threads {
        i.join().unwrap();
    }
}
