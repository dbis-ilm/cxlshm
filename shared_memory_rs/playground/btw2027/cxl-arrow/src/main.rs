use arrow::ffi::{FFI_ArrowSchema, to_ffi};
use arrow_buffer::{BufferBuilder, MutableBuffer};
use arrow_data::ArrayData;
use clap::Parser;
use log::info;
use shm_cxl::core::Cacheline;
use shm_cxl::cxl_v2::{CXLSharedMemSegment, SharedMemSegmentOptions, create_shared_memory_segment};

use arrow::array::Array;
use arrow::alloc::Allocation;
use arrow_array::types::Int32Type;
use arrow_array::{Float32Array, Int8Array, Int32Array, ListArray, RecordBatch};
use arrow_array::record_batch;

pub fn open_cxl_segment() -> CXLSharedMemSegment {
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    let options = SharedMemSegmentOptions::default_no_mem();
    let segment = create_shared_memory_segment(dev, size, options);
    info!(
        ">> CXL id {} / hosts {}",
        segment.id(),
        segment.num_hosts()
    );
   segment
}

//
fn create_single_arrow_array(cxl: &CXLSharedMemSegment) {

    let array = Int32Array::from(vec![Some(1), None, Some(3)]);
    let data = array.into_data();
    let (out_array, out_schema) = to_ffi(&data).unwrap();

    // TODO this doesnt really work at all as this is not a flatbuffer yet ...
}

fn attach_single_arrow_array(cxl: &CXLSharedMemSegment) {
    // fetch offset and create ArrayData and ArraySchema?
}

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(long, default_value = "")]
    pub is_: String,
}

impl Default for Cli {
    fn default() -> Self {
        Cli::parse_from(["cxl-arrow"])
    }
}

fn main() {
    let _ = env_logger::try_init();
    let args = Cli::parse();

    let cxl_seg = open_cxl_segment();

    if cxl_seg.is_leader() {
        create_single_arrow_array(&cxl_seg);
    }

    cxl_seg.barrier_all();

    if !cxl_seg.is_leader() {
        attach_single_arrow_array(&cxl_seg);
    }
}
