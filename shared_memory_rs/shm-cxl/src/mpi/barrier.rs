use crate::core::host::{MAX_HOSTS, get_machine_cnt, get_machine_id};
use crate::core::{Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync};
use crate::cxl::{CXLSharedState, cxl_typed_from_cl_sync, cxl_typed_new_sync};
use crate::cxl_write_sync;
use allocator_api2::alloc::Allocator;
use log::{trace,debug};
use std::sync::{Arc,OnceLock};
use std::alloc::Layout;

static GLOBAL_BARRIER: OnceLock<CXLBarrier> = OnceLock::new();

pub fn barrier_wait_all() {
    let nhosts = get_machine_cnt();
    debug!("barrier_wait_all() -> id:{} / nhosts:{nhosts}", get_machine_id());
    GLOBAL_BARRIER
        .get()
        .expect("lib not correctly initialized. Must use `set_barrier` before calling this function.")
        .waitfor(nhosts);
}
pub fn barrier_wait_for(nhosts: u16) {
    debug!("barrier_wait_for(nhosts={nhosts}) -> id:{}", get_machine_id());
    GLOBAL_BARRIER
        .get()
        .expect("lib not correctly initialized. Must use `set_barrier` before calling this function.")
        .waitfor(nhosts);
}

// overwrite hostname
pub fn set_global_barrier(b: CXLBarrier) {
    GLOBAL_BARRIER.set(b).expect("Barrier can be set only once");
}

#[derive(Default, Debug)]
pub struct CXLBarrier {
    base_cl: *mut Cacheline,

    cached_idx: u16, // The cacheline index used by this host

    // Per-host, host-local monotonic barrier generation. Incremented on every
    // `waitfor`. Because all hosts execute the same sequence of barriers in
    // lockstep, their generations agree; using it as the arrival/release token
    // (instead of a fixed 1/0 that gets reused) makes the barrier safe to
    // reuse — a fast host cannot lap a slow one, since generation N+1's tokens
    // differ from generation N's.
    generation: std::sync::atomic::AtomicU64,
}

// Send + Sync is fine -> state is saved in CXL shared memory

unsafe impl Send for CXLBarrier {}
unsafe impl Sync for CXLBarrier {}

impl CXLBarrier {
    #[inline]
    fn start_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }

    /// Creates a new CXLBarrier allocating memory from `alloc`.
    pub fn new(alloc: Arc<impl Allocator>) -> Self {
        debug!("CXLBarrier::init()");

        let layout = Layout::from_size_align(CXLBarrier::required_cxl_shared_state_cachelines_static(), 64).unwrap();
        let mem = alloc
            .allocate(layout)
            .unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        CXLBarrier::init(base_cl)
    }

    /// Treats `base_cl` as a `CXLBarrier` for MAX_HOSTS participants.
    pub fn init(base_cl: *mut Cacheline) -> Self {
        let id = get_machine_id() - 1;
        debug!("[{:#}] CXLBarrier::init(base_cl={base_cl:p}) -> id:{id}", Cacheline::ptr_to_offset(base_cl));

        let p = CXLBarrier {
            base_cl,
            cached_idx: id,
            generation: std::sync::atomic::AtomicU64::new(0),
        };
        // CL[0]
        cxl_typed_new_sync::<Self>(base_cl);
        // CL[1:MAX_HOSTS]
        let hosts_cl = p.start_cl();
        for n in 0..MAX_HOSTS {
            cl_set_zero_sync(unsafe { hosts_cl.add(n as usize) });
        }
        p
    }

    /// Tries to create a CXLBarrier from the given `base_cl`.
    pub fn from_cl(base_cl: *mut Cacheline) -> Option<Self> {
        let id = get_machine_id() - 1;
        debug!("[{:#}] CXLBarrier::from_cl(base_cl={base_cl:p}) -> id:{id}", Cacheline::ptr_to_offset(base_cl));

        cxl_typed_from_cl_sync::<Self>(base_cl, |_meta|{
            CXLBarrier {
                base_cl,
                cached_idx: id,
                generation: std::sync::atomic::AtomicU64::new(0),
            }
        })
    }

    /// Blocks until `nhosts` have entered this barrier.
    ///
    /// Layout: `start_cl()[0]` is the coordinator's release cell; `start_cl()[i]`
    /// (i in 1..nhosts) is host i's arrival cell. Both carry the current
    /// generation, which increases every barrier, so a stale value from a prior
    /// barrier never satisfies the next one and hosts stay in lockstep.
    ///
    /// Ordering: callers flush their shared writes (clwb + sfence) *before*
    /// entering, and invalidate (clflushopt + mfence) *after* leaving; because
    /// the generation store here is ordered after those flushes, observing a
    /// peer's arrival/release generation implies its data writes are visible.
    pub fn waitfor(&self, nhosts: u16) {
        use std::sync::atomic::Ordering;
        let g = self.generation.fetch_add(1, Ordering::Relaxed) + 1;

        if self.cached_idx == 0 {
            // Coordinator
            if nhosts == 1 {
                return;
            }
            debug!("[{:#}] CXLBarrier::waitfor(gen={g}) -> Coordinator", Cacheline::ptr_to_offset(self.base_cl));
            // Wait for every peer to reach generation g.
            for idx in 1..nhosts as usize {
                while cxl_read_cacheline_sync(unsafe { self.start_cl().add(idx) }).d[0] < g {
                    core::hint::spin_loop();
                }
            }
            // Release everyone.
            cxl_write_sync!((self.start_cl(), 0, g));
        } else {
            debug!("[{:#}] CXLBarrier::waitfor(gen={g}) -> idx:{}", self.cached_idx, Cacheline::ptr_to_offset(self.base_cl));
            // Announce arrival at generation g, then wait for the release.
            let my_arrival = unsafe { self.start_cl().add(self.cached_idx as usize) };
            cxl_write_sync!((my_arrival, 0, g));
            while cxl_read_cacheline_sync(self.start_cl()).d[0] < g {
                core::hint::spin_loop();
            }
        }
    }
}

impl CXLSharedState for CXLBarrier {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        // Header + 1 per Host
        1 + MAX_HOSTS
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        CXLBarrier::required_cxl_shared_state_cachelines_static()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        CXLBarrier::required_cxl_shared_state_cachelines_static()
    }
    fn get_cxl_type_id() -> u64 {
        0x34567321
    }
}

#[cfg(test)]
mod test {
    use log::info;
    use super::*;
    use crate::core::{allocator::os::OSAlloc, host::{PeerMachineID, set_machine_cnt, set_machine_id}, utils::set_global_offset};
    use std::sync::Arc;

    // `set_global_offset` is a process-global OnceLock; guard it so multiple
    // tests in the same binary don't double-set (and panic).
    fn ensure_global_offset() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| set_global_offset(0));
    }

    // Both barrier tests spin up a full simulated host cluster and lean on
    // process-global/thread-local state, so they must not run concurrently.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn base() {
        // This test does not verify correct cross host behaviour!
        let _serial = TEST_LOCK.lock().unwrap();

        let _ = env_logger::try_init();

        let os_alloc = OSAlloc::create();

        ensure_global_offset();

        set_machine_id(1);
        set_machine_cnt(MAX_HOSTS as u16);

        let barrier = CXLBarrier::new(Arc::new(os_alloc));
        let base_cl = barrier.base_cl as u64;
        set_global_barrier(barrier);

        let mut join_handles = vec![];
        for i in 1..MAX_HOSTS {
            join_handles.push(std::thread::spawn(move ||{
                set_machine_id(i as PeerMachineID + 1);
                let b = CXLBarrier::from_cl(base_cl as *mut Cacheline).unwrap();
                info!("[{}] Now starting to wait in barrier...", get_machine_id());
                b.waitfor(MAX_HOSTS as u16);
                info!("[{}] Through the barrier", get_machine_id());
            }));
        }

        info!("[{}] Now starting to wait in barrier...", get_machine_id());
        barrier_wait_all();
        info!("[{}] Through the barrier", get_machine_id());

        for i in join_handles {
            i.join().unwrap();
        }

        CXLBarrier::from_cl(base_cl as  *mut Cacheline).unwrap();
    }

    // Reproduces the cross-host lapping bug: each simulated host writes the
    // round number into its own slots, barriers, then reads every peer's slots
    // and checks they equal the current round. A correct, non-lapping,
    // reusable barrier keeps everyone in lockstep so every read sees exactly
    // `r`; the old fixed-1/0 barrier let a fast host lap a slow one, producing
    // stale (r-1) or future (r+1) reads.
    #[test]
    fn reuse_no_lapping() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let _serial = TEST_LOCK.lock().unwrap();

        const K: usize = 8;
        const ROUNDS: u64 = 20000;
        let n = MAX_HOSTS;

        // Run on a dedicated thread so the once-only thread-local setters
        // (set_machine_id/cnt/offset) see a clean thread regardless of how the
        // test harness schedules/reuses threads across tests.
        std::thread::spawn(move || {
        let os_alloc = OSAlloc::create();
        ensure_global_offset();
        set_machine_id(1);
        set_machine_cnt(n as u16);
        // Keep this barrier alive for the whole test (owns the shared cells);
        // this test drives every participant via its own `from_cl`, so it does
        // not touch the process-global `GLOBAL_BARRIER` (which is set-once).
        let _keep = CXLBarrier::new(Arc::new(os_alloc));
        let base_cl = _keep.base_cl as u64;

        let data: Arc<Vec<AtomicU64>> = Arc::new((0..n * K).map(|_| AtomicU64::new(0)).collect());
        let mism = Arc::new(AtomicU64::new(0));

        fn worker(idx: usize, b: &CXLBarrier, n: usize, data: &[AtomicU64], mism: &AtomicU64) {
            for r in 1..=ROUNDS {
                for j in 0..K {
                    data[idx * K + j].store(r, Ordering::Relaxed);
                }
                b.waitfor(n as u16);
                for h in 0..n {
                    if h == idx {
                        continue;
                    }
                    for j in 0..K {
                        if data[h * K + j].load(Ordering::Relaxed) != r {
                            mism.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                b.waitfor(n as u16);
            }
        }

        let mut handles = vec![];
        for i in 1..n {
            let data = data.clone();
            let mism = mism.clone();
            handles.push(std::thread::spawn(move || {
                set_machine_id(i as PeerMachineID + 1);
                set_machine_cnt(n as u16);
                let b = CXLBarrier::from_cl(base_cl as *mut Cacheline).unwrap();
                worker(i, &b, n, &data, &mism);
            }));
        }
        let b0 = CXLBarrier::from_cl(base_cl as *mut Cacheline).unwrap();
        worker(0, &b0, n, &data, &mism);

        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(mism.load(Ordering::Relaxed), 0, "barrier allowed lapping / stale cross-host reads");
        })
        .join()
        .unwrap();
    }
}
