use clap::Parser;
use shm_cxl::{
    core::{
        Cacheline, cxl_prefetch_sync_with_nops, cxl_prefetch_with_nops, cxl_read_cacheline_sync,
        cxl_write_cl_sync,
    },
    create_shared_memory_segment,
    cxl_obj::CXLConstantSizedObject,
    cxl_shm::SharedMemSegmentOptions,
    utils::open_test_cxl_dev,
};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(long, default_value_t = 0)]
    pub work_ns_min: u64,
    #[arg(long, default_value_t = 1000)]
    pub work_ns_max: u64,
    #[arg(long, default_value_t = 1000)]
    pub work_ns_step: u64,

    #[arg(long, default_value_t = 0)]
    pub work_ns_min_after_invalidate: u64,
    #[arg(long, default_value_t = 1000)]
    pub work_ns_max_after_invalidate: u64,
    #[arg(long, default_value_t = 1000)]
    pub work_ns_step_after_invalidate: u64,

    #[arg(long, default_value_t = 100000)]
    pub work_rounds: u64,

    #[arg(long, default_value_t = false)]
    pub use_sync_variant: bool,
}

/// Busy-wait for approximately `ns` nanoseconds.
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

fn bench(
    base_cl: *mut Cacheline,
    work_ns_1: u64,
    work_ns_2: u64,
    target_rounds: u64,
) -> (u64, u64, Duration) {
    let handshake_cl = unsafe { base_cl.add(256) };
    let mut state = 0u8;
    let mut local_rounds = 0;
    let mut last_value = cxl_read_cacheline_sync(base_cl).d[0];
    //let mut last_handshake_value = cxl_read_cacheline_sync(handshake_cl).d[0];
    let mut full_state_iterations = 0;
    let mut missed_value_counter = 0;
    let mut bench_duration = Duration::from_hours(0);
    let mut last_start;
    loop {
        match state {
            // Handshake
            0 => {
                cxl_write_cl_sync(handshake_cl, &Cacheline::empty());
                loop {
                    let handshake = cxl_read_cacheline_sync(handshake_cl);
                    if handshake.d[0] != 0 {
                        break;
                    }
                }
            }
            // Measure
            1 => {
                cxl_prefetch_with_nops(base_cl, work_ns_1 as usize);
                // Do some work to ensure the prefetch retrieved the data already
                spin_for_ns(work_ns_2);
            }
            _ => {
                last_start = Instant::now();

                //let v = cxl_read_cacheline_sync(base_cl);
                let v = unsafe { *base_cl };
                //let v = unsafe{read_volatile(base_cl)};

                bench_duration = bench_duration.saturating_add(last_start.elapsed());

                if v.d[0] != last_value {
                    last_value = v.d[0];
                    local_rounds += 1;
                    //last_last_value_t = Instant::now();
                } else {
                    /*println!(
                        "found {} and last was {} lasted for {} {}",
                        v.d[0],
                        last_value,
                        last_last_value_t.elapsed().as_nanos(),
                        last_handshake_value
                    );*/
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
    (full_state_iterations, missed_value_counter, bench_duration)
}

fn bench_sync(
    base_cl: *mut Cacheline,
    work_ns_1: u64,
    work_ns_2: u64,
    target_rounds: u64,
) -> (u64, u64, Duration) {
    let handshake_cl = unsafe { base_cl.add(256) };
    let mut state = 0u8;
    let mut local_rounds = 0;
    let mut last_value = cxl_read_cacheline_sync(base_cl).d[0];
    //let mut last_handshake_value = cxl_read_cacheline_sync(handshake_cl).d[0];
    let mut full_state_iterations = 0;
    let mut missed_value_counter = 0;
    let mut bench_duration = Duration::from_hours(0);
    let mut last_start;
    loop {
        match state {
            // Handshake
            0 => {
                cxl_write_cl_sync(handshake_cl, &Cacheline::empty());
                loop {
                    let handshake = cxl_read_cacheline_sync(handshake_cl);
                    if handshake.d[0] != 0 {
                        break;
                    }
                }
            }
            // Measure
            1 => {
                cxl_prefetch_sync_with_nops(base_cl, work_ns_1 as usize);
                // Do some work to ensure the prefetch retrieved the data already
                spin_for_ns(work_ns_2);
            }
            _ => {
                last_start = Instant::now();

                //let v = cxl_read_cacheline_sync(base_cl);
                let v = unsafe { *base_cl };
                //let v = unsafe{read_volatile(base_cl)};

                bench_duration = bench_duration.saturating_add(last_start.elapsed());

                if v.d[0] != last_value {
                    last_value = v.d[0];
                    local_rounds += 1;
                    //last_last_value_t = Instant::now();
                } else {
                    /*println!(
                        "found {} and last was {} lasted for {} {}",
                        v.d[0],
                        last_value,
                        last_last_value_t.elapsed().as_nanos(),
                        last_handshake_value
                    );*/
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
    (full_state_iterations, missed_value_counter, bench_duration)
}

fn the_other_side(base_cl: *mut Cacheline) {
    let mut cl = Cacheline::empty();
    let mut i: u64 = 1;
    loop {
        cl.d[0] = i;

        loop {
            let x = cxl_read_cacheline_sync(unsafe { base_cl.add(256) });
            if x.d[0] == 0 {
                break;
            }
            let next = cxl_read_cacheline_sync(unsafe { base_cl.add(1) });
            if next.d[0] == 1 {
                return;
            }
        }
        cxl_write_cl_sync(base_cl, &Cacheline::from_b0(i));
        cxl_write_cl_sync(unsafe { base_cl.add(256) }, &Cacheline::from_b0(i));

        i = i.wrapping_add(1);
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let (dev, size) = open_test_cxl_dev();
    let seg = create_shared_memory_segment(
        dev,
        SharedMemSegmentOptions::default()
            .with_hosts(2)
            .with_size(size),
    );
    let next_cl = seg.next_cl();

    let bench_fn = if args.use_sync_variant {
        bench_sync
    } else {
        bench
    };

    if seg.is_leader() {
        let mut end = Cacheline::empty();
        cxl_write_cl_sync(unsafe { next_cl.add(1) }, &end);

        println!("work_ns_1,work_ns_2,ns_per_read,full_state_iterations,missed_value_counter");
        // w2 is time between prefetch and read
        let mut w2 = args.work_ns_min;
        while w2 <= args.work_ns_max {
            // w1 is time between invalidate and prefetch
            let mut w = args.work_ns_min_after_invalidate;
            while w <= args.work_ns_max_after_invalidate {
                // warm up branch predictor / caches before timing each point
                let _ = bench_fn(next_cl, w, w2, 1000);

                let a = bench_fn(next_cl, w, w2, args.work_rounds);
                let duration_per_iter = (a.2.as_nanos() / a.0 as u128) as u64;
                println!("{w},{w2},{:?},{},{}", duration_per_iter, a.0, a.1);

                w += args.work_ns_step_after_invalidate;
            }
            w2 += args.work_ns_step;
        }

        end.d[0] = 1;
        cxl_write_cl_sync(unsafe { next_cl.add(1) }, &end);
        println!("done");
    } else {
        the_other_side(next_cl);
    }
}
