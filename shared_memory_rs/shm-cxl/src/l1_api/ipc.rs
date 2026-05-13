//! IPC endpoint over CXL shared memory.
//!
//! messages carry only a CXL offset + user tag. The application
//! is responsible for any MemoryObject reconstruction / metadata reads.
//! 
//! //! Layout in `pds.ipc_base`:
//!   [inbox_for_host0 : 1152B]
//!   [inbox_for_host1 : 1152B]
//!   [comp_for_host0  : 1152B]   // v1: initialised but unused
//!   [comp_for_host1  : 1152B]   // v1: initialised but unused
//!
//! Total = 4608 bytes (fits in 8192-byte ipc_base with room to spare).
use crate::l1_api::memory_management::MemoryObject;
use crate::l1_api::ownership::PeerID;
use crate::l0_api::primitives::Cacheline;
use crate::l0_api::ring_buffer::{
  RING_HEADER_CACHELINES, RING_CAPACITY, RING_SLOT_BYTES, RingError, RingReader, RingWriter,
};
use crate::l1_api::cxl::PersistantDataStructs;
use anyhow::{Result, anyhow};
use std::mem::transmute;
use std::time::{Duration, Instant};

/// Each ring (header + slots) occupies this many cachelines.
const RING_CACHELINES: isize = (RING_HEADER_CACHELINES + RING_CAPACITY) as isize;

/// Sentinel meaning "this message has no accociated CXL object".
pub const IPC_NO_OFFSET: u64 = u64::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IpcMsg {
    pub obj_offet: u64,
    pub user_tag: u64,      /// Application-defined semantic tag.
    pub seq: u64,
    pub _reserved: [u8; 40],
}
const _: () = assert!(std::mem::size_of::<IpcMsg>() == RING_SLOT_BYTES);

/// what the receiver gets from "await_msg"
#[derive(Clone, Copy, Debug)]
pub struct IpcRecv {
    pub sender_host: usize,
    pub obj_offset: Option<u64>,
    pub user_tag: u64,
    pub seq: u64,
}

pub struct IpcEndpoint {
    host_id: usize,
    peer_host: usize,

    inbox_reader: RingReader,  // reads inbox[host_id]
    inbox_writer: RingWriter,  // writes inbox[peer_host]

    // #[allow(dead_code)]
    // comp_reader: RingReader,   // reads comp[host_id]  (v1: unused)
    // #[allow(dead_code)]
    // comp_writer: RingWriter,  // writes comp[peer_host] (v1: unused)
    seq: u64,
}

unsafe impl Send for IpcEndpoint {}

impl IpcEndpoint {
    ///  Open the IPC endpoint 
    pub fn open() -> Result<Self> {
    
    }

    pub fn send(&mut self, obj_offset: Option<u64>, user_tag: u64) -> Result<()> {

    }

    pub fn await_msg(&mut self, timeout: Option<Duration>) -> Result<IpcRecv> {
        
    }
}


// // TODO
// // This could be implemented using rusts async/await stuff?
// // Or just poll+sleep for await?

// /// Send a ping message to the indicated Host
// pub fn ipc_send(target: PeerID, payload: Option<MemoryObject>) {}

// /// Wait until a ping message from any host is recieved
// pub fn ipc_await(target: PeerID) {}
