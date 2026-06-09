use crate::cxl_write;
use crate::l0_api::cxl_primitives::{CXLSharedState, Cacheline};
use crate::l0_api::cxl_primitives::{cxl_read_cacheline, cxl_write_cl};
use crate::l0_api::host::{MAX_HOSTS, get_machine_cnt, get_machine_id};
use log::{trace};

use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

static GLOBAL_BARRIER: OnceLock<Barrier> = OnceLock::new();

pub fn barrier_wait_all() {
    let nhosts = get_machine_cnt();
    GLOBAL_BARRIER
        .get()
        .expect("lib not correctly initialized")
        .waitfor(nhosts);
}
pub fn barrier_wait_for(nhosts: u16) {
    GLOBAL_BARRIER
        .get()
        .expect("lib not correctly initialized")
        .waitfor(nhosts);
}

// overwrite hostname
pub fn set_barrier(b: Barrier) {
    GLOBAL_BARRIER.set(b).expect("Barrier can be set only once");
}

#[derive(Default, Debug)]
pub struct Barrier {
    base_cl: *mut Cacheline,
    cached_idx: u16, // The cacheline index used by this host
}

impl Barrier {
    pub fn waitfor(&self, nhosts: u16) {
        trace!("waitfor(nhosts:{nhosts}) -> idx:{}", self.cached_idx);
        if self.cached_idx == 0 {
            cxl_write!((self.base_cl, 0, 0)); // I'm the master
            loop {
                // wait on all others
                let mut cnt = 0;
                for idx in 1..MAX_HOSTS {
                    cnt += cxl_read_cacheline(unsafe{self.base_cl.add(idx)}).d[0]
                }
                if cnt == (nhosts - 1) as u64 {
                    break;
                }
            }
            cxl_write!((self.base_cl, 0, 1)); //release all waiting
            thread::sleep(Duration::from_millis(1));
            cxl_write!((self.base_cl,0,0));
        } else {
            let my_barrier_cl = unsafe { self.base_cl.offset(self.cached_idx as isize) };
            cxl_write!((my_barrier_cl, 0, 1));// I'm here
            while cxl_read_cacheline(self.base_cl).d[0] == 0 {} //wait on master
            cxl_write!((my_barrier_cl, 0, 0)); //reset to waiting
        }
    }

    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        let id = get_machine_id() - 1;
        trace!("from_cl(idx:{id:?})");
        Barrier {
            base_cl: base_cl,
            cached_idx: id,
        }
    }

    pub fn init(base_cl: *mut Cacheline) -> Self {
        trace!("init(base:{base_cl:?})");
        let p = Barrier::from_cl(base_cl);
        for n in 0..MAX_HOSTS {
            cxl_write_cl(
                unsafe { base_cl.offset(n as isize) },
                &Cacheline::from_b0(0),
            );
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
