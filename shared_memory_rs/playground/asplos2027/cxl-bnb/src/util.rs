use log::info;
use mpi::collective::SystemOperation;
use mpi::environment::Universe;
use mpi::topology::Communicator;
use mpi::traits::CommunicatorCollectives;
use shm_cxl::core::invalidate;
use shm_cxl::core::load_and_store_fence;
use shm_cxl::core::prefetch_into_l0;
use shm_cxl::cxl_v2::CXLSharedMemSegment;
use shm_cxl::cxl_v2::SharedMemSegmentOptions;
use shm_cxl::cxl_v2::create_shared_memory_segment;
use shm_cxl::cxl_write_flush;
use std::cell::RefCell;
use std::ops::Sub;

use crate::Cli;

thread_local! {
    pub static FABRIC: RefCell<Option<TransportVariant>> = RefCell::new(Some(TransportVariant::NoTransport));
}
fn with_fabric<F, R>(f: F) -> R
where
    F: FnOnce(&mut TransportVariant) -> R,
{
    FABRIC.with(|cell| {
        let mut borrowed = cell.borrow_mut();
        if let Some(ref mut fabric) = *borrowed {
            f(fabric)
        } else {
            panic!("Fabric not initialized!");
        }
    })
}

pub fn on_fabric_id() -> u32 {
    with_fabric(|f| f.id())
}

pub fn is_root() -> bool {
    on_fabric_id() == 0
}

pub fn all_reduce(local: u64) -> u64 {
    with_fabric(|f| f.all_reduce(local))
}

pub fn barrier() {
    with_fabric(|f| f.barrier());
}

pub fn create_mpi_transport() {
    let universe = mpi::initialize().unwrap();

    info!(
        ">> MPI Variant  rank {} / world {}",
        universe.world().rank(),
        universe.world().size()
    );
    FABRIC.with(|f| {
        *f.borrow_mut() = Some(TransportVariant::Mpi(universe));
    });
}

pub fn create_cxl_transport(args: &Cli, v: u32) {
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    let options = SharedMemSegmentOptions::default().with_hosts(args.num_hosts);
    let segment = create_shared_memory_segment(dev, size, options);
    info!(
        ">> CXL Variant({v}) id {} / hosts {}",
        segment.id(),
        segment.config.num_hosts
    );
    let cxl_fabric = match v {
        0 => TransportVariant::CXL(segment),
        _ => TransportVariant::CXLv2((segment, State::default())),
    };
    FABRIC.set(Some(cxl_fabric));
}

trait Fabric {
    fn id(&self) -> u32;
    // To send all result data to the lead process
    fn all_reduce(&mut self, local_result: u64) -> u64;

    fn barrier(&self);
}

#[derive(Default)]
struct State {
    reduce_state: u8,
}

enum TransportVariant {
    NoTransport,
    Mpi(Universe),
    CXL(CXLSharedMemSegment),
    CXLv2((CXLSharedMemSegment, State)),
}

impl Fabric for TransportVariant {
    fn id(&self) -> u32 {
        match self {
            TransportVariant::NoTransport => 0,
            TransportVariant::Mpi(universe) => {
                let comm = universe.world();
                comm.rank() as u32
            }
            // MPI ranks are 0-based so convert as long as CXL machine_ids are 1 based
            TransportVariant::CXL(segment) => segment.id() as u32 - 1,
            TransportVariant::CXLv2((segment, _state)) => segment.id() as u32 - 1,
        }
    }

    fn all_reduce(&mut self, local_result: u64) -> u64 {
        match self {
            TransportVariant::NoTransport => local_result,
            TransportVariant::Mpi(universe) => {
                let comm = universe.world();
                let mut global_result = 0;
                comm.all_reduce_into(&local_result, &mut global_result, SystemOperation::max());
                global_result
            }
            TransportVariant::CXL(segment) => {
                let mut global_result = local_result;
                let sharing_cls = segment.next_free_cl();
                let id = segment.id();

                // Write
                cxl_write_flush!((sharing_cls.add(id.sub(1).into()), local_result));
                for i in 0..segment.config.num_hosts {
                    if i + 1 != id.into() {
                        invalidate(unsafe { sharing_cls.add(i) });
                    }
                }
                load_and_store_fence();

                // Barrier
                segment.com.barrier.wait_for_all();

                // Read others
                for i in 0..segment.config.num_hosts {
                    if i + 1 != id.into() {
                        let v = unsafe { *sharing_cls.add(i) };
                        if v.d[0] > global_result.into() {
                            global_result = v.d[0];
                        }
                    }
                }
                global_result
            }
            TransportVariant::CXLv2((segment, state)) => {
                // A latency hiding variant

                let mut global_result = local_result;
                let sharing_cls = segment.next_free_cl();
                let id = segment.id();

                // Write
                cxl_write_flush!((sharing_cls.add(id.sub(1).into()), local_result));

                match state.reduce_state {
                    0 => {
                        // State 1 - invalidate
                        for i in 0..segment.config.num_hosts {
                            if i + 1 != id.into() {
                                invalidate(unsafe { sharing_cls.add(i) });
                            }
                        }
                        state.reduce_state = 1;
                        return local_result;
                    }
                    1 => {
                        // State 2 - Prefetch
                        for i in 0..segment.config.num_hosts {
                            if i + 1 != id.into() {
                                prefetch_into_l0(unsafe { sharing_cls.add(i) });
                            }
                        }
                        state.reduce_state = 2;
                        return local_result;
                    }
                    _ => {
                        // State 3 - Read
                        for i in 0..segment.config.num_hosts {
                            if i + 1 != id.into() {
                                let v = unsafe { *sharing_cls.add(i) };
                                if v.d[0] > global_result.into() {
                                    global_result = v.d[0];
                                }
                            }
                        }
                        state.reduce_state = 0;
                    }
                }
                global_result
            }
        }
    }

    fn barrier(&self) {
        match self {
            TransportVariant::NoTransport => {
            },
            TransportVariant::Mpi(universe) => {
                let comm = universe.world();
                comm.barrier();
            }
            TransportVariant::CXL(segment) => segment.com.barrier.wait_for_all(),
            TransportVariant::CXLv2((segment, _state)) => segment.com.barrier.wait_for_all(),
        }
    }
}
