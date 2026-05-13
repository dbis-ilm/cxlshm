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
    pub obj_offset: u64,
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

    #[allow(dead_code)]
    comp_reader: RingReader,   // reads comp[host_id]  (v1: unused)
    #[allow(dead_code)]
    comp_writer: RingWriter,  // writes comp[peer_host] (v1: unused)
    seq: u64,
}

unsafe impl Send for IpcEndpoint {}

impl IpcEndpoint {
    ///  Open the IPC endpoint for 'host_id' (must be 0 or 1 in v1).
    pub fn open(
        pds: &PersistantDataStructs,
        host_id: usize,
        init: bool    
    ) -> Result<Self> {
        if host_id >= 2 {
            return Err(anyhow!("ipc: host_id must be 0 or 1, got {host_id}"));
        }
        let peer_host = 1 - host_id;

        // Sanity: ipc_base must be big enough for 4 rings.
        let need = 4 * (RING_HEADER_CACHELINES + RING_CAPACITY) * RING_SLOT_BYTES;
        if pds.ipc_base_len() < need {
            return Err(anyhow!(
                "ipc: ipc_base_len() = {} < required {}",
                pds.ipc_base_len(),
                need
            ));
        }

        let base = pds.ipc_base_cl();
        let inbox_for_0 = base;
        let inbox_for_1 = unsafe { base.offset(RING_CACHELINES)} ;
        let comp_for_0  = unsafe { base.offset(RING_CACHELINES * 2) };
        let comp_for_1  = unsafe { base.offset(RING_CACHELINES * 3) };

        let (inbox_my, inbox_peer, comp_my, comp_peer): (
             *mut Cacheline, *mut Cacheline, *mut Cacheline, *mut Cacheline
            ) = if host_id == 0 {
                (inbox_for_0, inbox_for_1, comp_for_0,comp_for_1)
        } else {
            (inbox_for_1, inbox_for_0, comp_for_1, comp_for_0)
        };

        let inbox_reader = unsafe { RingReader::open(inbox_my, init) };
        let inbox_writer = unsafe { RingWriter::open(inbox_peer, init) };
        let comp_reader = unsafe {RingReader::open(comp_my, init) };
        let comp_writer = unsafe { RingWriter::open(comp_peer, init)};

        let _ = PeerID::set_local_host(host_id);

        Ok(IpcEndpoint {
            host_id, peer_host, 
            inbox_reader, inbox_writer,
            comp_reader, comp_writer,
            seq: 0,
        })
    }

    pub fn host_id(&self) -> usize { self.host_id }
    pub fn peer_host(&self) -> usize {self.peer_host }

    /// Send a message to the peer
    /// 
    /// 'obj_offset = None' - pure notification.
    /// 'obj_offset= Some(o)' - peer can resolve 'o' against the CXL base 
    pub fn send(&mut self, obj_offset: Option<u64>, user_tag: u64) -> Result<()> {
        let msg = IpcMsg {
            obj_offset: obj_offset.unwrap_or(IPC_NO_OFFSET),
            user_tag,
            seq: self.seq,
            _reserved: [0; 40],
        };

        let bytes: [u8; RING_SLOT_BYTES] = unsafe { transmute(msg) };
        match self.inbox_writer.try_push(&bytes) {
            Ok(()) => {
                self.seq = self.seq.wrapping_add(1);
                Ok(())
            }
            Err(RingError::Full) => Err(anyhow!("ipc send: peer inbox full")),
            Err(e) => Err(anyhow!("ipc send: {:?}", e)),
        }

    }

    /// Try to receive a single message; non-blocking.
    pub fn try_recv(&mut self) -> Result<Option<IpcRecv>> {
        match self.inbox_reader.try_pop() {
            Ok(bytes) => {
                let msg: IpcMsg = unsafe { transmute(bytes) };
                let obj_offset = if msg.obj_offset == IPC_NO_OFFSET {
                    None
                } else {
                    Some(msg.obj_offset)
                };
                Ok(Some(IpcRecv { sender_host: self.peer_host, 
                    obj_offset, 
                    user_tag: msg.user_tag, 
                    seq: msg.seq }))
            }
            Err(RingError::Empty) => Ok(None),
            Err(e) => Err(anyhow!("ipc try_recv: {:?}", e)),
        }
    }

    /// Block until a message arrives, or `timeout` elapses.
    /// `timeout = None` blocks forever.
    pub fn await_msg(&mut self, timeout: Option<Duration>) -> Result<IpcRecv> {
        let start = Instant::now();
        loop {
            if let Some(r) = self.try_recv()? {
                return Ok(r);
            }

            if let Some(t) = timeout {
                if start.elapsed() >= t {
                    return Err(anyhow!("ipc await: timeout"));
                }
            }
            std::hint::spin_loop();
        }        
    }

    /// Make progress on background work. v1: completion ring is unused, so
    /// this is a no-op. Returns the number of background events processed.
    pub fn progress(&mut self) -> usize {
        0
    }
}


// // TODO
// // This could be implemented using rusts async/await stuff?
// // Or just poll+sleep for await?

// /// Send a ping message to the indicated Host
// pub fn ipc_send(target: PeerID, payload: Option<MemoryObject>) {}

// /// Wait until a ping message from any host is recieved
// pub fn ipc_await(target: PeerID) {}
