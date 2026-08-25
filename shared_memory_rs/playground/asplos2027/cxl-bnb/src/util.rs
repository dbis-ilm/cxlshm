use mpi::collective::SystemOperation;
use mpi::environment::Universe;
use mpi::topology::Communicator;
use mpi::traits::CommunicatorCollectives;
use shm_cxl::core::invalidate;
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

pub fn all_reduce(local: u64) -> u64 {
    with_fabric(|f| f.all_reduce(local))
}

pub fn create_mpi_transport() {
    println!(">> MPI Variant");
    let universe = mpi::initialize().unwrap();
    FABRIC.with(|f| {
        *f.borrow_mut() = Some(TransportVariant::Mpi(universe));
    });
}

pub fn create_cxl_transport(args: &Cli) {
    println!(">> CXL Variant");
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    let options = SharedMemSegmentOptions::default().with_hosts(args.num_hosts);
    let segment = create_shared_memory_segment(dev, size, options);
    let cxl_fabric = TransportVariant::CXL((segment, State::default()));
    FABRIC.set(Some(cxl_fabric));
}

trait Fabric {
    fn id(&self) -> u32;
    // To send all result data to the lead process
    fn all_reduce(&self, local_result: u64) -> u64;
}

#[derive(Default)]
struct State {
    term_state: u8,
    term_last_val: bool,
}

enum TransportVariant {
    NoTransport,
    Mpi(Universe),
    CXL((CXLSharedMemSegment, State)),
}

impl Fabric for TransportVariant {
    fn id(&self) -> u32 {
        match self {
            TransportVariant::NoTransport => 0,
            TransportVariant::Mpi(universe) => {
                let comm = universe.world();
                comm.rank() as u32
            }
            TransportVariant::CXL((segment, state)) => segment.id() as u32,
        }
    }

    fn all_reduce(&self, local_result: u64) -> u64 {
        match self {
            TransportVariant::NoTransport => {
                local_result
            }
            TransportVariant::Mpi(universe) => {
                let comm = universe.world();
                let mut global_result = 0;
                comm.all_reduce_into(&local_result, &mut global_result, SystemOperation::max());
                global_result
            }
            TransportVariant::CXL((segment, state)) => {
                let mut global_result = 0u64;
                let sharing_cls = segment.next_free_cl();
                let id = segment.id();

                // Write
                cxl_write_flush!((sharing_cls.add(id.sub(1).into()), local_result));
                for i in 0..segment.config.num_hosts {
                    if i + 1 != id.into() {
                        invalidate(unsafe { sharing_cls.add(i) });
                    }
                }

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
                println!("[{id}] {local_result:?}");
                global_result
            }
        }
    }
}
