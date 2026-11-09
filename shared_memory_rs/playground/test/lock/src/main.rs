use clap::Parser;
use shm_cxl::create_shared_memory_segment;
use shm_cxl::cxl_obj::CXLConstantSizedObject;
use shm_cxl::cxl_shm::{CXLSharedMemSegment, SharedMemSegmentOptions};
use shm_cxl::mutex::CXLMutex;
use shm_cxl::mutex::n_host::{BakeryLock, TournamentPetersonLock};
use shm_cxl::mutex::two_host::PetersonLock;
use shm_cxl::{
    core::cxl_read_cacheline_sync,
    cxl_write_sync,
    utils::{now_nsec, open_test_cxl_dev},
};

fn run_peterson(args: &Cli, segment: CXLSharedMemSegment) {
    let n = args.n as usize;

    if segment.num_hosts() != 2 {
        panic!("PetersonLock requires num_hosts==2");
    }
    let cxl_mem = segment.next_cl();

    let l = PetersonLock::init(cxl_mem, &segment.context).unwrap();
    let counter_cl = unsafe { cxl_mem.add(3) };
    cxl_write_sync!((counter_cl, 0));

    let stepcnt = if segment.is_leader() {
        n - (segment.num_hosts() - 1) * (n / segment.num_hosts())
    } else {
        n / segment.num_hosts()
    };
    let mut steps = vec![0; stepcnt];

    // Bench
    segment.barrier_all();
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

    segment.barrier_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_tournament(args: &Cli, segment: CXLSharedMemSegment) {
    let n = args.n as usize;

    let cxl_mem = segment.next_cl();

    let l = TournamentPetersonLock::init(cxl_mem, &segment.context);
    let counter_cl = l.next_cl();
    cxl_write_sync!((counter_cl, 0));

    let stepcnt = n / segment.num_hosts();
    let mut steps = vec![0; stepcnt];

    // Bench
    segment.barrier_all();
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

    segment.barrier_all();
    let final_step = cxl_read_cacheline_sync(counter_cl).d[0];

    if final_step != n as u64 {
        println!("Error {final_step} != {n}");
        for i in steps {
            print!("{:?} ", i);
        }
    }
    println!("");
}

fn run_bakery(args: &Cli, segment: CXLSharedMemSegment) {
    let n = args.n as usize;

    let cxl_mem = segment.next_cl();

    let l = BakeryLock::init(cxl_mem, &segment.context);
    let counter_cl = l.next_cl();
    cxl_write_sync!((counter_cl, 0));

    let stepcnt: usize;
    if segment.is_leader() {
        stepcnt = n - (segment.num_hosts() - 1) * (n / segment.num_hosts());
    } else {
        stepcnt = n / segment.num_hosts();
    }
    let mut steps = vec![0; stepcnt];

    // Bench
    segment.barrier_all();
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

    segment.barrier_all();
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
    pub num_hosts: usize,
}

///
/// This must be run on two hosts at the same time!
///
fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    assert!(args.n as usize % args.num_hosts == 0);

    let (dev, size) = open_test_cxl_dev();

    let opts = SharedMemSegmentOptions::default()
        .with_size(size)
        .with_hosts(args.num_hosts);
    let segment = create_shared_memory_segment(dev, opts);

    println!("Running locktest for {}", args.locktype.as_str());

    match args.locktype.as_str() {
        "peterson" => run_peterson(&args, segment),
        "pt" => run_tournament(&args, segment),
        "bakery" => run_bakery(&args, segment),
        _ => panic!("Invalid locktype"),
    };
}
