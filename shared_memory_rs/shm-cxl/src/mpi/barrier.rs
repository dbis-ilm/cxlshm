use crate::core::host::{MAX_HOSTS, get_machine_cnt, get_machine_id};
use crate::core::{Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync, cxl_write_cl_sync};
use crate::cxl::CXLSharedState;
use crate::cxl_write_sync;
use log::{error, trace};
use std::sync::OnceLock;

static GLOBAL_BARRIER: OnceLock<CXLBarrier> = OnceLock::new();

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
pub fn set_barrier(b: CXLBarrier) {
    GLOBAL_BARRIER.set(b).expect("Barrier can be set only once");
}

#[derive(Default, Debug)]
pub struct CXLBarrier {
    base_cl: *mut Cacheline,

    cached_idx: u16, // The cacheline index used by this host
}

// Send + Sync is fine -> state is saved in CXL shared memory

unsafe impl Send for CXLBarrier {}
unsafe impl Sync for CXLBarrier {}

impl CXLBarrier {
    #[inline]
    fn start_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }

    pub fn init(base_cl: *mut Cacheline) -> Self {
        let id = get_machine_id() - 1;
        trace!("CXLBarrier::init(b:{base_cl:?}) -> id:{id}");

        let p = CXLBarrier {
            base_cl,
            cached_idx: id,
        };
        // CL[0]
        cxl_write_cl_sync(base_cl, &Cacheline::from_b0(CXLBarrier::get_cxl_type_id()));
        // CL[1:MAX_HOSTS]
        let hosts_cl = p.start_cl();
        for n in 0..MAX_HOSTS {
            cl_set_zero_sync(unsafe { hosts_cl.add(n as usize) });
        }
        p
    }

    pub fn from_cl(base_cl: *mut Cacheline) -> Option<Self> {
        let id = get_machine_id() - 1;
        trace!("CXLBarrier::from_cl(b:{base_cl:?}) -> id:{id}");

        let meta = cxl_read_cacheline_sync(base_cl);
        if meta.d[0] != CXLBarrier::get_cxl_type_id() {
            error!("invalid barrier marker at given base_cl");
            None
        } else {
            Some(CXLBarrier {
                base_cl: base_cl,
                cached_idx: id,
            })
        }
    }

    pub fn waitfor(&self, nhosts: u16) {
        trace!("waitfor(nhosts:{nhosts}) -> idx:{}", self.cached_idx);
        if self.cached_idx == 0 {
            // I'm the coordinator
            cxl_write_sync!((self.start_cl(), 0, 1)); // Tell others to sync
            loop {
                // wait on all others
                let mut cnt = 0;
                for idx in 1..MAX_HOSTS {
                    cnt += cxl_read_cacheline_sync(unsafe { self.start_cl().add(idx) }).d[0]
                }
                if cnt == (nhosts - 1) as u64 {
                    break;
                }
            }
            cxl_write_sync!((self.start_cl(), 0, 0)); // release all waiting
        } else {
            // I'm another node
            while cxl_read_cacheline_sync(self.start_cl()).d[0] != 1 {} //wait on coordinator
            let my_barrier_cl = unsafe { self.start_cl().add(self.cached_idx.into()) };
            cxl_write_sync!((my_barrier_cl, 0, 1)); // I'm here
            while cxl_read_cacheline_sync(self.start_cl()).d[0] == 1 {} //wait on coordinator open
            cxl_write_sync!((my_barrier_cl, 0, 0)); // reset to waiting
        }
    }
}

const VALID_MARKER: u64 = 0x34567321;
impl CXLSharedState for CXLBarrier {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        MAX_HOSTS
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        CXLBarrier::required_cxl_shared_state_cachelines_static()
    }
    fn get_cxl_type_id() -> u64 {
        VALID_MARKER
    }
}

// There's no test. I can't test CXL without other hosts
