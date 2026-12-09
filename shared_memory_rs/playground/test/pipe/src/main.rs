use shm_cxl::com::ComOptions;
use shm_cxl::core::host::PeerID;
use shm_cxl::cxl::{Ctx, RuntimeContext};
use shm_cxl::cxl_shm::SharedMemSegmentOptions;
use shm_cxl::utils::open_test_cxl_dev;
use shm_cxl::{core::Cacheline, cxl_shm::CXLSharedMemSegment};
use std::{env, thread, time};

fn main() {
    let mut force_reset = false;
    let mut channels = Vec::new();

    let mut it = env::args().skip(1);
    let mut num_hosts;
    while let Some(a) = it.next() {
        if let Some(r) = a.strip_prefix("id=") {
            let id = r.to_string().parse::<u64>().unwrap();
            channels.push(id);
            println!("got id {id}");
        } else if let Some(r) = a.strip_prefix("num_hosts=") {
            num_hosts = r.to_string().parse::<u16>().unwrap();
            println!("using num_hosts={num_hosts:?}");
        } else if a == "reset" {
            force_reset = true;
        }
    }
    println!("Reset? {force_reset}");

    let (dev, size) = open_test_cxl_dev();

    let opts = SharedMemSegmentOptions::default()
        .with_size(size)
        .with_com_opts(ComOptions::default().with_named_pipes());
    let ctx = Ctx::new(RuntimeContext::default_leader());
    let segment = CXLSharedMemSegment::init(dev, &ctx);

    println!("cxl init done");
    segment.barrier_all();

    thread::sleep(time::Duration::from_millis(
        1000 + 5 * (segment.id() as u64),
    ));
    println!("done sleeping");
    segment.barrier_all();

    let dev_ptr = dev as u64;
    let mut threads = vec![];
    for c in channels {
        //spawn thread + ping pong
        threads.push(thread::spawn(move || {
            // Get the segment as another host
            let base_cl = dev_ptr as *mut Cacheline;
            let ctx = Ctx::new(RuntimeContext::new(
                opts,
                0,
                PeerID::from_machine_id(c as u16),
            ));
            let segment = CXLSharedMemSegment::from_cl(base_cl, &ctx);

            //Case B
            let mut myc = segment
                .com
                .named_pipes
                .unwrap()
                .get_or_create_pipe(c)
                .unwrap();

            for n in 0..64 {
                let _ = myc.try_push(&Cacheline::from_b0(c + n));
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
