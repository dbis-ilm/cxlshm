use clap::Parser;
use shm_cxl::{
    core::{
        Cacheline, cxl_read_cacheline_sync, cxl_write_cl_sync, host::LEADER_ID, invalidate,
        prefetch_into_l0,
    },
    utils::{init_n_host_ids, open_test_cxl_dev},
};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(long, default_value_t = 0)]
    pub work_ns_min: u64,

    #[arg(long, default_value_t = 1000)]
    pub work_ns_max: u64,

    #[arg(long, default_value_t = 50)]
    pub work_ns_step: u64,

    #[arg(long, default_value_t = 100000)]
    pub work_rounds: u64,
}

/// Busy-wait for approximately `ns` nanoseconds. Portable (no intrinsics),
/// works on both your dev machine and the real CXL boxes.
#[inline]
fn spin_for_ns(ns: u64) {
    if ns == 0 {
        return;
    }
    let target = Duration::from_nanos(ns);
    let start = Instant::now();
    while start.elapsed() < target {
        std::hint::black_box(()); // prevent the loop from being optimized away
    }
}

fn bench(base_cl: *mut Cacheline, work_ns_1: u64, work_ns_2: u64, target_rounds: u64) -> (u64, u64) {
    let mut state = 0u8;
    let mut local_rounds = 0;
    let mut last_value = cxl_read_cacheline_sync(base_cl).d[0];
    let mut full_state_iterations = 0;
    let mut missed_value_counter = 0;
    loop {
        //thread::sleep(Duration::from_secs(1));
        match state {
            0 => {
                invalidate(base_cl);
                // Do some work so that the invalidate is done
                // if the invalidate is not done the prefetch could just retrieve the old
                // value again maybe?
                spin_for_ns(work_ns_1);
            }
            1 => {
                prefetch_into_l0(base_cl);
                // Do some work to ensure the prefetch retrieved the data already
                spin_for_ns(work_ns_2);
            }
            _ => {
                let v = unsafe { *base_cl };
                if v.d[0] != last_value {
                    last_value = v.d[0];
                    local_rounds += 1;
                } else {
                    missed_value_counter += 1;
                }
                full_state_iterations += 1;
                if local_rounds > target_rounds {
                    break;
                }
            }
        }
        state = (state + 1) % 3;
    }
    (full_state_iterations, missed_value_counter)
}

fn the_other_side(base_cl: *mut Cacheline) {
    let mut cl = Cacheline::empty();
    for i in 1..=u64::MAX {
        cl.d[0] = i;
        cxl_write_cl_sync(base_cl, &cl);

        if i % 1000 == 0 {
            let next = cxl_read_cacheline_sync(unsafe { base_cl.add(1) });
            if next.d[0] == 1 {
                return;
            }
        }
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let (dev, _size) = open_test_cxl_dev();
    let myid = init_n_host_ids(dev, 2, Some(5000));
    if myid == LEADER_ID as u16 {
        let mut end = Cacheline::empty();
        cxl_write_cl_sync(unsafe { dev.add(1) }, &end);

        println!("work_ns_1,work_ns_2,ns_per_round,full_state_iterations,missed_value_counter");
        // w2 is time between prefetch and read
        let mut w2 = args.work_ns_min;
        while w2 <= args.work_ns_max {
            // w1 is time between invalidate and prefetch
            let mut w = args.work_ns_min;
            while w <= args.work_ns_max {
                // warm up branch predictor / caches before timing each point
                let _ = bench(dev, w, w2, 1000);

                let bench_start = std::time::Instant::now();
                let a = bench(dev, w, w2, args.work_rounds);
                println!(
                    "{w},{w2},{:?},{},{}",
                    bench_start.elapsed().as_nanos() / args.work_rounds as u128,
                    a.0,
                    a.1
                );

                w += args.work_ns_step;
            }
            w2 += args.work_ns_step;
        }

        end.d[0] = 1;
        cxl_write_cl_sync(unsafe { dev.add(1) }, &end);
    } else {
        loop {
            the_other_side(dev);
        }
    }
}
