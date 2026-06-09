use clap::Parser;
use dimes2026::utils::{
    Cli, JoinKey, RowID, TableRow, get_build_table_simple, get_probe_table_simple,
};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::l0_api::cxl_hash_map::CXLHashMap;
use shm_cxl::l0_api::cxl_primitives::Cacheline;
use shm_cxl::l0_api::host::{get_machine_cnt, get_machine_id, set_machine_cnt, set_machine_id};
use shm_cxl::l1_api::barrier::barrier_wait_all;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::utils::{FnvBuildHasher, FnvHashMap, init_n_host_ids, open_test_cxl_dev};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, BufReader, prelude::*};
use std::sync::Arc;
use std::time;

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
    htsize: usize,
    bsize: usize,
    build_table: &Vec<TableRow>,
    probe_table: &Vec<TableRow>,
    base: *mut Cacheline,
    alloc: A,
) -> Vec<(RowID, RowID)>
where
    A: Allocator,
{
    let nhosts = get_machine_cnt();
    let myid = get_machine_id();
    println!("me:{myid} of hosts:{nhosts}");

    let hm: CXLHashMap<A> =
        CXLHashMap::try_new(base, htsize, bsize, nhosts.into(), Arc::new(alloc)).unwrap();

    let build_slice_size = build_table.len() / (nhosts as usize);
    let slice_start = build_slice_size * ((myid - 1) as usize);

    // TODO 0:copy tables to CXL region + flush
    // 1.. wait and invalidate CXL region

    let start = time::SystemTime::now();
    for i in slice_start..slice_start + build_slice_size {
        let e: &TableRow = &build_table[i];
        hm.insert(e.join_key.0, e.row.0);
    }

    let build_time = start.elapsed();
    println!("build_time: {build_time:?}");

    barrier_wait_all();

    let mut result = vec![];
    let probe_slice_size = probe_table.len() / (nhosts as usize);
    let slice_start = probe_slice_size * ((myid - 1) as usize);

    let probe_start = time::SystemTime::now();
    for i in slice_start..slice_start + probe_slice_size {
        let e: &TableRow = &probe_table[i];
        let res = hm.get_values(e.join_key.0);
        for j in res {
            result.push((e.row, RowID::from_value(j.1)));
        }
    }
    barrier_wait_all();
    let probe_time = probe_start.elapsed();
    println!("probe_time: {probe_time:?}");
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

    //let res: Box<dyn Iterator<Item = (RowID, RowID)>> = match args.num_hosts {
    let res: Vec<(RowID, RowID)> = match args.num_hosts {
        0 => run_baseline(
            args.ht_buckets,
            args.ht_bucket_capacity,
            &build_table,
            &probe_table,
        ),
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

            let persist: PersistantDataStructs;
            if myid == 1 {
                persist = PersistantDataStructs::init(dev, size);
            } else {
                persist = PersistantDataStructs::from_cl(dev);
            }
            let cxl_alloc = persist.alloc;
            println!("init done");

            // TODO cxl needs tables in cxl...
            barrier_wait_all();

            let r = run_cxl(
                args.ht_buckets,
                args.ht_bucket_capacity,
                &build_table,
                &probe_table,
                dev,
                cxl_alloc,
            );

            if myid == 1 {
                //TODO assemble CXL
                let b = run_baseline(
                    args.ht_buckets,
                    args.ht_bucket_capacity,
                    &build_table,
                    &probe_table,
                );
                //check
                assert!(r.len() == b.len(), "Results must have the same length");
                for i in 0..r.len() {
                    assert!(r[i].0 == r[i].0);
                    assert!(r[i].1 == r[i].1);
                }
            }
            r
        }
    };
    for i in res {
        println!("{i:?}");
    }
}
