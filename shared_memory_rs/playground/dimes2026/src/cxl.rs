use crate::utils;
use crate::utils::Cli;
use crate::utils::HashJoinRunner;
use crate::utils::RowID;
use crate::utils::TableARow;
use crate::utils::TableBRow;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::l0_api::cxl_hash_map::CXLHashMap;
use shm_cxl::l0_api::cxl_primitives::Cacheline;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::utils::{init_n_host_ids, open_test_cxl_dev};
use std::sync::Arc;
use std::{env, thread, time};

pub fn run_cxl(args: &utils::Cli) {
    let (dev, size) = open_test_cxl_dev();
    let myid = init_n_host_ids(dev, args.num_hosts, Some(5000));
    thread::sleep(time::Duration::from_millis(50 * (myid as u64)));

    let persist: PersistantDataStructs;
    if myid == 0 {
        persist = PersistantDataStructs::init(dev, size);
    } else {
        persist = PersistantDataStructs::from_cl(dev);
    }

    let named_pipes = persist.named_pipes;
    let barrier = persist.barrier;

    println!("init done");

    thread::sleep(time::Duration::from_millis(1000 + 5 * (myid as u64)));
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

#[derive(Debug)]
pub struct CXLHashJoin<A>
where
    A: Allocator,
{
    args: Cli,
    hm: CXLHashMap<A>,
}

impl<A> CXLHashJoin<A>
where
    A: Allocator,
{
    pub fn new(args: Cli, base: *mut Cacheline, alloc: A) -> Self {
        Self {
            args,
            hm: CXLHashMap::try_new(
                base,
                args.buckets.into(),
                256,
                args.num_hosts.into(),
                Arc::new(alloc),
            )
            .unwrap(),
        }
    }
    pub fn build(&mut self, build_table: &Vec<TableARow>) {
        for i in build_table {
            self.hm.insert(i.join_key_a.0, i.row_a.0);
        }
    }

    pub fn probe(&self, probe_side: &Vec<TableBRow>) -> Vec<(RowID, RowID)> {
        let mut result = vec![];
        for i in probe_side {
            let res = self.hm.get_values(i.join_key_b.0);
            for j in res {
                result.push((i.row_b,RowID::from_value(j.1)));
            }
        }
        result
    }
}

impl<A> HashJoinRunner for CXLHashJoin<A>
where
    A: Allocator,
{
    fn run_hj(&mut self, build_table: &Vec<TableARow>, probe_table: &Vec<TableBRow>) -> Box<dyn Iterator<Item = (RowID, RowID)>> {
        self.build(build_table);
        Box::new(self.probe(probe_table).into_iter())
    }
}
