use clap::Parser;
use shm_cxl::com::barrier::CXLBarrier;
use shm_cxl::com::barrier::{barrier_wait_all, set_global_barrier};
use shm_cxl::core::host::PeerID;
use shm_cxl::cxl::CXLSharedState;
use shm_cxl::cxl_v2::{CXLSizedObject, Ctx, RuntimeContext, SharedMemSegmentOptions};
use shm_cxl::mutex::GenericLock;
use shm_cxl::mutex::n_host::{BakeryLock, TournamentPetersonLock};
use shm_cxl::mutex::two_host::PetersonLock;
use shm_cxl::{
    core::{Cacheline, cxl_read_cacheline_sync},
    cxl_write_sync,
    utils::{init_n_host_ids, now_nsec, open_test_cxl_dev},
};
use std::thread;
use std::time::Duration;

fn run_peterson(cxl_mem: *mut Cacheline, args: &Cli, ctx: Ctx) {
    let n = args.n as usize;

    if ctx.num_hosts() != 2 {
        panic!("PetersonLock requires num_hosts==2");
    }

    let l = PetersonLock::init(cxl_mem).unwrap();
    let counter_cl = unsafe { cxl_mem.add(3) };
    cxl_write_sync!((counter_cl, 0));

    let stepcnt = if ctx.is_leader() {
        n - (ctx.num_hosts() - 1) * (n / ctx.num_hosts())
    } else {
        n / ctx.num_hosts()
    };
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_tournament(cxl_mem: *mut Cacheline, args: &Cli, ctx: Ctx) {
    let n = args.n as usize;

    let l = TournamentPetersonLock::init(cxl_mem, ctx.num_hosts());
    let counter_cl = unsafe { cxl_mem.add(l.required_cxl_shared_state_cachelines()) };
    cxl_write_sync!((counter_cl, 0));

    let stepcnt = n / ctx.num_hosts();
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_bakery(cxl_mem: *mut Cacheline, args: &Cli, ctx: Ctx) {
    let n = args.n as usize;

    let l = BakeryLock::init(cxl_mem, ctx.num_hosts());

    let counter_cl = unsafe { cxl_mem.add(l.required_cachelines()) };
    cxl_write_sync!((counter_cl, 0));

    let stepcnt: usize;
    if ctx.is_leader() {
        stepcnt = n - (ctx.num_hosts() - 1) * (n / ctx.num_hosts());
    } else {
        stepcnt = n / ctx.num_hosts();
    }
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier_wait_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench
    //
    println!("Finished in {te}ns/step");

    barrier_wait_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(long)]
    pub locktype: String,

    #[arg(long, default_value_t = 100)]
    pub n: u32,
}

///
/// This must be run on two hosts at the same time!
///
fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let num_hosts = std::env::var("CXL_NUM_HOSTS")
        .unwrap()
        .parse::<usize>()
        .unwrap() as u16;

    assert!(args.n as usize % num_hosts as usize == 0);

    let (mut dev, _size) = open_test_cxl_dev();
    let myid = init_n_host_ids(dev, num_hosts, Some(5000));

    let config = SharedMemSegmentOptions::default().with_hosts(num_hosts as usize);
    let rt = RuntimeContext::new(config, dev as u64, PeerID::from_machine_id(myid));
    let ctx = Ctx::new(rt);

    let b = if ctx.is_leader() {
        CXLBarrier::init(dev, ctx.clone())
    } else {
        thread::sleep(Duration::from_millis(100));
        CXLBarrier::from_cl(dev, ctx.clone()).unwrap()
    };
    dev = unsafe { dev.add(b.required_cxl_shared_state_cachelines()) };

    set_global_barrier(b);

    match args.locktype.as_str() {
        "peterson" => run_peterson(dev, &args, ctx),
        "pt" => run_tournament(dev, &args, ctx),
        "bakery" => run_bakery(dev, &args, ctx),
        _ => panic!("Invalid locktype"),
    };
}
