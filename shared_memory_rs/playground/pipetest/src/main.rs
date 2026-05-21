//use crate::cxl_write;
use shm_cxl::l1_api::pipe::{Pipe,init_named_pipe_structs,get_or_create_pipe};
//use shm_cxl::l1_api::pipe::{Pipe};

use shm_cxl::l0_api::cxl_mutex::TournamentPetersonLock;
use shm_cxl::l0_api::cxl_primitives::CXLSharedState;
use shm_cxl::l0_api::host::MAX_HOSTS;
use shm_cxl::l0_api::host::PeerMachineID; 
//use std::mem::transmute;
use llfree::TreesLock;



//use shm_cxl::l0_api::cxl_mutex::CXLMutex;
use shm_cxl::{
    cxl_write,
    l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline},
    utils::{now_nsec, open_test_cxl_dev, two_host_sync_barrier},
};
use std::{thread, time,env};

struct wrapped_cl(* mut Cacheline);
unsafe impl Send for wrapped_cl {}
unsafe impl Sync for wrapped_cl {}

fn main() {
let mut force_reset = false;
let mut channels=Vec::new();


    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(r) = a.strip_prefix("id=") {
            let id =Some(r.to_string()).unwrap().parse::<u64>().unwrap();
            channels.push(id);
            println!("got id {id}");
        }
        else if a== "reset"{
            force_reset=true;
        }
    }

    println!("Reset? {force_reset}");
    

    let (base, _) = open_test_cxl_dev();
    //let mut persist=PersistantDataStructs::load(base,force_reset);
    let lock = match force_reset {
            true => TournamentPetersonLock::init(base, MAX_HOSTS),
            false => TournamentPetersonLock::from_cl_header(base),
        };
    println!("lock done");
    let next_cl = unsafe { base.add(lock.required_cxl_shared_state_cachelines()) };
    assert!(next_cl as usize % 64 == 0);

    let named_pipes_cl=next_cl;
    if force_reset {
        init_named_pipe_structs(lock,named_pipes_cl);
    }
    println!("init done");
    //Cacheline::print_hex(named_pipes_cl);
    
    let hidden_namedpipe= named_pipes_cl as usize;
    

    let mut threads = vec![];
    for c in channels {
        //spawn thread + ping pong
        threads.push(thread::spawn(move || {
            let named_pipes=hidden_namedpipe as *mut Cacheline;
            //Cacheline::print_hex(named_pipes);
            let mut myc=get_or_create_pipe(lock,named_pipes,c);

            for n in 0..64 {
                loop {
                    if myc.try_push(&Cacheline::from_b0(c+n)).is_ok() {
                        break;
                    }
                }
                let r = loop {
                    match myc.try_pop() {
                        Ok(cl) => break cl,
                        Err(_) => continue,
                    }
                };
                assert_eq!(c+n, r.d[0]);
            }
        }));
        thread::sleep(time::Duration::from_millis(100));
    }
    
    for i in threads {
       i.join().unwrap();
    }
}
