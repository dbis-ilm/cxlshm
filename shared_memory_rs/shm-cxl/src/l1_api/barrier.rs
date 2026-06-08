use crate::cxl_write;
use crate::l0_api::cxl_mutex::{TournamentPetersonLock,PetersonLightLock};
use crate::l0_api::cxl_primitives::{cxl_read_cacheline,cxl_write_cl};
use crate::l0_api::cxl_primitives::{CXLSharedState, Cacheline};
//use crate::l0_api::cxl_ring_buffer::{CXLRingBuffer, RingError};
use crate::l0_api::host::{get_machine_id,get_machine_cnt,MAX_HOSTS};
use anyhow::Result;
use llfree::TreesLock;
use log::{debug, trace};


use std::sync::OnceLock;


static GLOBAL_BARRIER: OnceLock<Barrier> = OnceLock::new();


pub fn barrier_wait_all() {
    let nhosts=get_machine_cnt();
    GLOBAL_BARRIER.get().expect("lib not correctly initialized").waitfor(nhosts);
}
pub fn barrier_wait_for(nhosts:u16) {
    GLOBAL_BARRIER.get().expect("lib not correctly initialized").waitfor(nhosts);
}

// overwrite hostname
pub fn set_barrier(b:Barrier) {
    GLOBAL_BARRIER.set(b).expect("Barrier can be set only once");
}



#[derive(Default, Debug)]
pub struct Barrier {
    base_cl: *mut Cacheline,
    cached_id: u16,
}


impl Barrier {

    pub fn waitfor(&self,nhosts:u16) {
        if self.cached_id==0 { // I'm the master
            cxl_write_cl(unsafe {self.base_cl.offset(self.cached_id as isize)}, &Cacheline::from_b0(1));
            loop { // wait on all others
                let mut cnt=0u16;
                for n in 1..MAX_HOSTS{
                    cnt += cxl_read_cacheline(self.base_cl).d[0] as u16
                }
                if cnt==(nhosts-1) {
                    break;
                }
            }
            cxl_write_cl(unsafe {self.base_cl.offset(self.cached_id as isize)}, &Cacheline::from_b0(0)); //release all waiting
        }
        else
        {
            cxl_write_cl(unsafe {self.base_cl.offset(self.cached_id as isize)}, &Cacheline::from_b0(1)); // I'm here

            let mut cnt=0;
            while cxl_read_cacheline(self.base_cl).d[0]==0 {}; //wait on master
            cxl_write_cl(unsafe {self.base_cl.offset(self.cached_id as isize)}, &Cacheline::from_b0(0)); //reset to waiting
        }

    }
    
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        let id = get_machine_id();    
        trace!("init barrier {id:?})");
        Barrier {
            base_cl: base_cl,
            cached_id:id,
        }
    }

    pub fn init(base_cl: *mut Cacheline) -> Self {
        trace!("init barrier @ {base_cl:?})");

        let p = Barrier::from_cl(base_cl);
        for n in 0..MAX_HOSTS {
            cxl_write_cl(unsafe {base_cl.offset(n as isize)}, &Cacheline::from_b0(0));
        } 

        p
    }
}

impl CXLSharedState for Barrier {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        MAX_HOSTS
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        Barrier::required_cxl_shared_state_cachelines_static()
    }
}


unsafe impl Send for Barrier {}
unsafe impl Sync for Barrier {}

// There's no test. I can't test CXL without other hosts

