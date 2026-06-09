use clap::Parser;
use dimes2026::utils::{
    Cli, JoinKey, RowID, TableRow, get_build_table_simple, get_probe_table_simple,
};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::l0_api::cxl_hash_map::CXLHashMap;
use shm_cxl::l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline};
use shm_cxl::l0_api::host::{
    PeerMachineID, get_machine_cnt, get_machine_id, set_machine_cnt, set_machine_id,
};
use shm_cxl::l1_api::barrier::barrier_wait_all;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::l1_api::cxl_allocs::bitmap::CXLBitMapAlloc;
use shm_cxl::utils::{FnvBuildHasher, FnvHashMap, init_n_host_ids, open_test_cxl_dev};
use std::alloc::Layout;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, BufReader, prelude::*};
use std::time::{self, Duration};

fn run_baseline(
    htsize: usize,
    bsize: usize,
    build_table: &Vec<TableRow>,
    probe_table: &Vec<TableRow>,
) -> Vec<(RowID, RowID)> {
    let mut hm: FnvHashMap<JoinKey, Vec<(JoinKey, RowID)>> =
        FnvHashMap::with_capacity_and_hasher(htsize, FnvBuildHasher::new());

    let start = time::SystemTime::now();

    for i in build_table {
        hm.entry(i.join_key)
            .or_insert(Vec::with_capacity(bsize))
            .push((i.join_key, i.row));
    }
    let build_time = start.elapsed();
    println!("build_time: {build_time:?}");

    let mut result = vec![];
    let probe_start = time::SystemTime::now();
    for i in probe_table {
        if let Some(get) = hm.get(&i.join_key) {
            for j in get {
                result.push((i.row, { *j }.1));
            }
        }
    }
    let probe_time = probe_start.elapsed();
    println!("probe_time: {probe_time:?}");
    result
}

fn run_cxl<A>(
    build_table: &Vec<TableRow>,
    probe_table: &Vec<TableRow>,
    hm: &CXLHashMap<A>,
) -> Vec<(RowID, RowID)>
where
    A: Allocator,
{
    let nhosts = get_machine_cnt();
    let myid = get_machine_id();

    let build_slice_size = build_table.len() / (nhosts as usize);
    let slice_start = build_slice_size * ((myid - 1) as usize);

    println!("Starting build phase...");
    let start = time::SystemTime::now();
    for i in slice_start..slice_start + build_slice_size {
        let e: &TableRow = &build_table[i];
        hm.insert(e.join_key.0, e.row.0);
    }
    let build_time = start.elapsed();
    println!("cxl_build_time: {build_time:?}");
    barrier_wait_all();

    let mut result = vec![];
    let probe_slice_size = probe_table.len() / (nhosts as usize);
    let slice_start = probe_slice_size * ((myid - 1) as usize);

    println!("Starting probe phase...");
    let probe_start = time::SystemTime::now();
    for i in slice_start..slice_start + probe_slice_size {
        let e: &TableRow = &probe_table[i];
        let res = hm.get_values(e.join_key.0);
        for j in res {
            result.push((e.row, RowID::from_value(j.1)));
        }
    }
    let probe_time = probe_start.elapsed();
    println!("cxl_probe_time: {probe_time:?}");
    barrier_wait_all();

    result
}

fn loadfile(fname: String, v: &mut Vec<TableRow>, mut start_row_id: u64) {
    println!("Loading {fname}");
    let file = File::open(fname).expect("filename has to be a valid file");
    let reader = BufReader::new(file);

    //let mut retval : Vec<TableRow>;
    let mut i = 0;
    for line in reader.lines() {
        v.push(TableRow {
            join_key: JoinKey(
                line.expect("kein Ahnung")
                    .trim()
                    .parse::<u64>()
                    .expect("Should be an integer"),
            ),
            row: RowID(start_row_id),
        });
        start_row_id += 1;
        i += 1;
    }
    println!("Loaded {i} lines");
}

fn print_hash(v: u64) {
    let mut hasher = shm_cxl::utils::FnvHasher::default();
    let jk = JoinKey(v);
    jk.hash(&mut hasher);
    let idx = hasher.finish();
    println!("hash({v})={idx}");
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    //print_hash(1);
    //print_hash(10);

    let mut build_table: Vec<TableRow> = Vec::<TableRow>::new();
    if args.buildfile != "none" {
        loadfile(args.buildfile, &mut build_table, 1000);
    } else {
        build_table = get_build_table_simple();
    }

    let mut probe_table: Vec<TableRow> = Vec::<TableRow>::new();
    if args.probefile != "none" {
        loadfile(args.probefile, &mut probe_table, 10000000);
    } else {
        probe_table = get_probe_table_simple();
    }

    match args.num_hosts {
        0 => {
            let res = run_baseline(
                args.ht_buckets,
                args.ht_bucket_capacity,
                &build_table,
                &probe_table,
            );
            for i in res {
                println!("{i:?}");
            }
        }
        _ => {
            let (dev, size) = open_test_cxl_dev();
            if args.num_hosts > 1 {
                init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
            } else {
                // set dummy
                set_machine_id(1);
                set_machine_cnt(1);
            };
            let myid = get_machine_id();
            std::thread::sleep(std::time::Duration::from_millis(50 * (myid as u64)));

            let hm: CXLHashMap<CXLBitMapAlloc>;
            let mut persist: PersistantDataStructs;
            if myid == 1 {
                persist = PersistantDataStructs::init(dev, size);
                hm = CXLHashMap::try_new(
                    dev,
                    args.ht_buckets,
                    args.ht_bucket_capacity,
                    args.num_hosts,
                    persist.alloc.clone(),
                )
                .unwrap();
                println!("{:?}",cxl_read_cacheline(unsafe{ hm.get_base().sub(1)}));
                println!("{:?}",cxl_read_cacheline( hm.get_base()));
                println!("{:?}",cxl_read_cacheline(unsafe{ hm.get_base().add(1)}));
                println!(
                    "CXLHashMap at {:?} {:?} {dev:p}",
                    hm.get_base(),
                    hm.get_as_offset()
                );

                /*
                let probe_side_table = persist.alloc.allocate(Layout::from_size_align(2000, 64).unwrap()).unwrap();
                let probe_side_table_as_offset = probe_side_table.as_ptr() as *mut Cacheline as u64 - dev as u64;
                for i in build_table {

                }
                */
                // TODO 0:copy tables to CXL region + flush
                // 1.. wait and invalidate CXL region

                if args.num_hosts > 1 {
                    // Now tell the other hosts where they should expect stuff to be
                    for i in 2..=args.num_hosts {
                        // Send build side table location
                        //persist.ipc.try_send_to(i as PeerMachineID, &Cacheline::from_b0(probe_side_table_as_offset)).unwrap();
                        // Send probe side table location
                        //persist.ipc.try_send_to(i as PeerMachineID, payload);
                        // Send HastTable location
                        persist
                            .ipc
                            .try_send_to(
                                i as PeerMachineID,
                                &Cacheline::from_b0(hm.get_as_offset()),
                            )
                            .unwrap();
                    }
                }
            } else {
                persist = PersistantDataStructs::from_cl(dev);
                /*
                // Get shared build side table
                let (_,bt_cl) = persist
                    .ipc
                    .try_pop_from(1 as PeerMachineID, Some(Duration::from_millis(100)))
                    .unwrap();
                let cl_from_offset: *mut TableRow = unsafe { dev.add(bt_cl.d[0] as usize) };
                build_table = unsafe { Vec::from_raw_parts(cl_from_offset, 1000, 1000) };

                // Get shared probe side table
                let (_,pt_cl) = persist
                    .ipc
                    .try_pop_from(1 as PeerMachineID, Some(Duration::from_millis(100)))
                    .unwrap();
                let cl_from_offset: *mut TableRow = unsafe { dev.add(pt_cl.d[0] as usize) };
                probe_table = unsafe { Vec::from_raw_parts(cl_from_offset, 1000, 1000) };
                */
                // Get shared HashTable
                let (_, cl_hm) = persist
                    .ipc
                    .try_pop_from(1 as PeerMachineID, Some(Duration::from_millis(100)))
                    .unwrap();
                let cl_from_offset: *mut Cacheline = unsafe { dev.add(cl_hm.d[0] as usize) };
                println!("{:?}",cxl_read_cacheline(unsafe{cl_from_offset.sub(1)}));
                println!("{:?}",cxl_read_cacheline(cl_from_offset));
                println!("{:?}",cxl_read_cacheline(unsafe{cl_from_offset.add(1)}));
                println!("CXLHashMap at {:?} {:?} {dev:p}", cl_from_offset, cl_hm.d[0]);
                hm = CXLHashMap::from_cl(dev, cl_from_offset, persist.alloc.clone());
            }
            println!("-- init done --");

            barrier_wait_all();

            let res = run_cxl(&build_table, &probe_table, &hm);
            for i in &res {
                println!("{i:?}");
            }

            if myid == 1 {
                //TODO assemble CXL

                // Validity check
                let b = run_baseline(
                    args.ht_buckets,
                    args.ht_bucket_capacity,
                    &build_table,
                    &probe_table,
                );
                //check
                assert!(res.len() == b.len(), "Results must have the same length");
                for i in 0..res.len() {
                    assert!(res[i].0 == res[i].0);
                    assert!(res[i].1 == res[i].1);
                }
                println!("<< Result is correct >>");
            }
        }
    };
}
