use shm_cxl::core::mutex::common::TreesLock;
use shm_cxl::core::host::get_machine_cnt;
use shm_cxl::core::host::get_machine_id;
use shm_cxl::core::mutex::common::CXLMutex;
use shm_cxl::core::mutex::n_host::{BakeryLock, TournamentPetersonLock};
use shm_cxl::core::mutex::two_host::PetersonLock;
use shm_cxl::cxl::PersistantDataStructs;
use shm_cxl::core::com::barrier::barrier_wait_all;
use shm_cxl::{
    core::{Cacheline, cxl_read_cacheline_sync},
    cxl_write_sync,
    utils::{init_n_host_ids, now_nsec, open_test_cxl_dev},
};
use std::{env, thread, time};

fn run_peterson(cxl_mem: *mut Cacheline, mem: *mut Cacheline, myid: u16, n: usize, nhosts: usize) {
    let l = PetersonLock::init(cxl_mem).unwrap();
    let stepcnt: usize;
    if myid == 0 {
        stepcnt = n - (nhosts - 1) * (n / nhosts);
    } else {
        stepcnt = n / nhosts;
    }
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(mem).d[0];
        cxl_write_sync!((mem, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(mem).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_tournament(
    cxl_mem: *mut Cacheline,
    mem: *mut Cacheline,
    myid: u16,
    n: usize,
    nhosts: usize,
) {
    let l = TournamentPetersonLock::init(cxl_mem, nhosts);
    let stepcnt: usize;
    if myid == 0 {
        stepcnt = n - (nhosts - 1) * (n / nhosts);
    } else {
        stepcnt = n / nhosts;
    }
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(mem).d[0];
        cxl_write_sync!((mem, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(mem).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_bakery(cxl_mem: *mut Cacheline, mem: *mut Cacheline, myid: u16, n: usize, nhosts: usize) {
    let l = BakeryLock::init(cxl_mem, nhosts);
    let stepcnt: usize;
    if myid == 0 {
        stepcnt = n - (nhosts - 1) * (n / nhosts);
    } else {
        stepcnt = n / nhosts;
    }
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(mem).d[0];
        cxl_write_sync!((mem, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(mem).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

///
/// This must be run on two hosts at the same time!
///
fn main() {
    let mut it = env::args().skip(1);
    let mut num_hosts = 0;
    let mut locktype = 0;
    let mut n = 100;
    while let Some(a) = it.next() {
        if let Some(r) = a.strip_prefix("num_hosts=") {
            num_hosts = r.to_string().parse::<u16>().unwrap();
        } else if let Some(r) = a.strip_prefix("n=") {
            n = r.to_string().parse::<usize>().unwrap();
        } else if a == "locktype=peterson" {
            locktype = 0;
        } else if a == "locktype=tournament" {
            locktype = 1;
        } else if a == "locktype=bakery" {
            locktype = 2;
        } else if let Some(r) = a.strip_prefix("locktype=") {
            locktype = r.to_string().parse::<usize>().unwrap();
        }
    }
    println!("using num_hosts={num_hosts:?}");
    println!("using n={n:?}");
    println!(
        "using locktype={}",
        match locktype {
            0 => "peterson",
            1 => "tournament",
            2 => "bakery",
            _ => "invalid!",
        }
    );

    let (dev, size) = open_test_cxl_dev();
    init_n_host_ids(dev, num_hosts, Some(5000));
    let myid = get_machine_id();
    let nhosts = get_machine_cnt() as usize;
    let persist: PersistantDataStructs;
    //if force_reset {
    if myid == 0 {
        persist = PersistantDataStructs::init(dev, size);
    } else {
        thread::sleep(time::Duration::from_millis(100)); // "force" 0 to be first
        persist = PersistantDataStructs::from_cl_sync(dev);
    }

    println!("cxl init done");

    if locktype == 0 && nhosts > 2 {
        panic!("PetersonLock only works with 2 hosts");
    }

    let cxl_mem = unsafe { dev.add((1 << 30) / 64) }; //1GB offset
    let mem = unsafe { cxl_mem.add(4096 / 64) }; // 4KB offset

    if myid == 0 {
        cxl_write_sync!((mem, 0)); //locktests expect mem to start with 0
        barrier_wait_all();
    } else {
        barrier_wait_all();
    }

    println!("lock init done");
    match locktype {
        0 => run_peterson(cxl_mem, mem, myid, n, nhosts),
        1 => run_tournament(cxl_mem, mem, myid, n, nhosts),
        2 => run_bakery(cxl_mem, mem, myid, n, nhosts),
        _ => panic!("Invalid locktype"),
    };
}
