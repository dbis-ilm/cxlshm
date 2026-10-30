use clap::Parser;
use shm_cxl::com::barrier::CXLBarrier;
use shm_cxl::cxl::CXLSharedState;
use shm_cxl::cxl_v2::{CXLSizedObject, Ctx};
use shm_cxl::mutex::CXLLockObject;
use shm_cxl::mutex::n_host::{BakeryLock, TournamentPetersonLock};
use shm_cxl::mutex::two_host::PetersonLock;
use shm_cxl::utils::init_n_host_ids;
use shm_cxl::utils::test::new_ctx_with_default_options_for;
use shm_cxl::{
    core::{Cacheline, cxl_read_cacheline_sync},
    cxl_write_sync,
    utils::{now_nsec, open_test_cxl_dev},
};

fn run_peterson(cxl_mem: *mut Cacheline, args: &Cli, barrier: &CXLBarrier, ctx: Ctx) {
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
    barrier.wait_for_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench

    println!("Finished in {te}ns/step");

    barrier.wait_for_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_tournament(cxl_mem: *mut Cacheline, args: &Cli, barrier: &CXLBarrier, ctx: Ctx) {
    let n = args.n as usize;

    let l = TournamentPetersonLock::init(cxl_mem, ctx.num_hosts());
    let counter_cl = unsafe { cxl_mem.add(l.required_cxl_shared_state_cachelines()) };
    cxl_write_sync!((counter_cl, 0));

    let stepcnt = n / ctx.num_hosts();
    let mut steps = vec![0; stepcnt];

    // Bench
    barrier.wait_for_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench

    println!("Finished in {te}ns/step");

    barrier.wait_for_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_bakery(cxl_mem: *mut Cacheline, args: &Cli, barrier: &CXLBarrier, ctx: Ctx) {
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
    barrier.wait_for_all();
    let ts = now_nsec();
    for i in 0..stepcnt {
        l.lock();

        steps[i] = cxl_read_cacheline_sync(counter_cl).d[0];
        cxl_write_sync!((counter_cl, steps[i] + 1));

        l.unlock();
    }
    let te = (now_nsec() - ts) / (n as u128);
    // End of Bench

    println!("Finished in {te}ns/step");

    barrier.wait_for_all();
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

    #[arg(long, default_value_t = 2)]
    pub num_hosts: u16,
}

///
/// This must be run on two hosts at the same time!
///
fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    assert!(args.n as usize % args.num_hosts as usize == 0);

    let (dev, _size) = open_test_cxl_dev();
    let myid = init_n_host_ids(dev, args.num_hosts, Some(5000));

    let ctx = new_ctx_with_default_options_for(myid, args.num_hosts as usize);

    let barrier = if ctx.is_leader() {
        CXLBarrier::init(dev, ctx.clone())
    } else {
        std::thread::sleep(std::time::Duration::from_millis(100));
        CXLBarrier::from_cl(dev, ctx.clone()).unwrap()
    };
    let free_space = unsafe { dev.add(barrier.required_cxl_shared_state_cachelines()) };

    match args.locktype.as_str() {
        "peterson" => run_peterson(free_space, &args, &barrier, ctx),
        "pt" => run_tournament(free_space, &args, &barrier, ctx),
        "bakery" => run_bakery(free_space, &args, &barrier, ctx),
        _ => panic!("Invalid locktype"),
    };
}
