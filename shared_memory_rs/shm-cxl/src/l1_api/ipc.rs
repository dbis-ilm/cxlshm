//! IPC endpoint over CXL shared memory, generalised to N hosts.
//!
//! Topology: N*(N-1) directed inbox rings. Each ring is 1 producer and 
//! 1 consumer. 
//! 
//!   index 0 : 0 -> 1
//!   index 1:  0 -> 2
//!   index 2:  1 -> 0
//!   index 3:  1 -> 2
//!   index 4:  2 -> 0
//!   index 5:  2 -> 1
//! 
use crate::cxl_write;
use crate::l1_api::ownership::PeerID;
use crate::l0_api::primitives::Cacheline;
use crate::l0_api::ring_buffer::{
  RING_HEADER_CACHELINES, RING_CAPACITY, RING_SLOT_BYTES, RING_TOTAL_BYTES, RingError, RingReader, RingWriter,
};
use crate::l1_api::cxl::PersistantDataStructs;
use anyhow::{Result, anyhow};
use std::mem::transmute;
use std::time::{Duration, Instant};

/// Each ring (header + slots) occupies this many cachelines.
const RING_CACHELINES: isize = (RING_HEADER_CACHELINES + RING_CAPACITY) as isize;

/// Sentinel meaning "this message has no accociated CXL object".
pub const IPC_NO_OFFSET: u64 = u64::MAX;

/// How many directed inbox rings are needed for "n_hosts" hosts.
/// N * (N-1)
pub const fn ring_needed(n_hosts: usize) -> usize {
    n_hosts * (n_hosts.saturating_sub(1))
} 

/// Bytes of 'ipc_base' required for 'n_hosts' hosts.
pub const fn ipc_bytes_needed(n_hosts: usize) -> usize {
    ring_needed(n_hosts) * RING_TOTAL_BYTES
}

#[inline]
fn ring_index(src: usize, dst: usize, n:usize) -> usize {
    debug_assert!(src != dst && src < n && dst < n);
    src * (n-1)  + if dst > src { dst - 1} else { dst }
}

#[inline]
unsafe  fn ring_base_cl(ipc_base_cl: *mut Cacheline, src: usize, dst: usize, n:usize) -> *mut Cacheline {
    let idx = ring_index(src, dst, n) as isize;
    let stride = (RING_HEADER_CACHELINES + RING_CAPACITY) as isize;
    unsafe  { ipc_base_cl.offset(idx * stride)}
}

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
    n_hosts: usize,

    writers: Vec<Option<RingWriter>>,  
    readers: Vec<Option<RingReader>>, 
    rr_cursor: usize,    /// Round-robin cursor for fairness across multiple peers.
    seq: u64,
}

unsafe impl Send for IpcEndpoint {}

impl IpcEndpoint {
    ///  Open the IPC endpoint for 'host_id' (must be 0 or 1 in v1).
    pub fn open(
        pds: &PersistantDataStructs,
        host_id: usize,
        n_hosts: usize,
        init: bool    
    ) -> Result<Self> {
        if n_hosts < 2 {
            return Err(anyhow!("ipc: n_hosts must be >= 2, got {n_hosts}"));
        }
        if host_id >= n_hosts {
            return Err(anyhow!("ipc: host_id = {host_id} out of range for n_hosts = {n_hosts}"));
        }

        let need = ipc_bytes_needed(n_hosts);
        if pds.ipc_base_len() < need {
            return Err(anyhow!(
                "ipc: ipc_base_len()={} < required {} for {} hosts", 
                pds.ipc_base_len(), 
                need,
                n_hosts
            ));
        }
        let ipc_cl =  pds.ipc_base_cl();

        if init {
            for src in 0..n_hosts {
                for dst in 0..n_hosts {
                    if src == dst {
                        continue;
                    }
                    let tail_cl = unsafe { ring_base_cl(ipc_cl, src, dst, n_hosts)};
                    let head_cl = unsafe { tail_cl.add(1) };
                    cxl_write!((tail_cl, 0u64), (head_cl, 0u64));
                }
            }

        }
        let mut writers: Vec<Option<RingWriter>> = (0..n_hosts).map(|_| None).collect();
        let mut readers: Vec<Option<RingReader>> = (0..n_hosts).map(|_| None).collect();

        for peer in 0..n_hosts {
            if peer == host_id {
                continue;
            }
            let w_base = unsafe { ring_base_cl(ipc_cl, host_id, peer, n_hosts)};
            let r_base = unsafe { ring_base_cl(ipc_cl, peer, host_id, n_hosts)};
            writers[peer] = Some(unsafe { RingWriter::open(w_base, false) });
            readers[peer] = Some(unsafe { RingReader::open(r_base, false) });
        }

        let _ = PeerID::set_local_host(host_id);

        Ok(IpcEndpoint {
           host_id,
           n_hosts,
           writers,
           readers,
           rr_cursor: 0,
           seq: 0,
        })
    }

    pub fn host_id(&self) -> usize { self.host_id }
    pub fn n_hosts(&self) -> usize {self.n_hosts }

    /// Send a message to the `target_host`
    /// 
    /// 'obj_offset = None' - pure notification.
    /// 'obj_offset= Some(o)' - peer can resolve 'o' against the CXL base 
    pub fn send(&mut self, target_host: usize, obj_offset: Option<u64>, user_tag: u64) -> Result<()> {
        if target_host == self.host_id {
            return Err(anyhow!("ipc send: cannot send to self"));
        }

        if target_host >= self.n_hosts {
            return Err(anyhow!(
                "ipc send: target_host={} out of range (n_hosts={})",
                target_host,
                self.n_hosts
            ));
        }

        let msg = IpcMsg {
            obj_offset: obj_offset.unwrap_or(IPC_NO_OFFSET),
            user_tag,
            seq: self.seq,
            _reserved: [0; 40],
        };

        let bytes: [u8; RING_SLOT_BYTES] = unsafe { transmute(msg) };

        let writer = self.writers[target_host]
            .as_mut()
            .expect("writer slot populated for valid target");
        match writer.try_push(&bytes) {
            Ok(()) => {
                self.seq = self.seq.wrapping_add(1);
                Ok(())
            }
            Err(RingError::Full) => Err(anyhow!(
                "ipc send: inbox[{}->{}] full",
                self.host_id,
                target_host)),
            Err(e) => Err(anyhow!("ipc send: {:?}", e)),
        }
    }

    ///  Non-blocking. Polls all inbox readers round-robin.
    pub fn try_recv(&mut self) -> Result<Option<IpcRecv>> {
        let n = self.n_hosts;
        for i in  0..n {
            let peer = (self.rr_cursor + i) % n;
            if peer == self.host_id {
                continue;
            }
            let reader = match self.readers[peer].as_mut() {
                Some(r) => r,
                None => continue,
            };
            match reader.try_pop() {
                Ok(bytes) => {
                    self.rr_cursor = (peer + 1) % n;
                    let msg: IpcMsg = unsafe { transmute(bytes)};
                    let obj_offset = if msg.obj_offset == IPC_NO_OFFSET {
                        None
                    } else {
                        Some(msg.obj_offset)
                    };
                    return Ok(Some(IpcRecv {
                        sender_host: peer,
                        obj_offset,
                        user_tag: msg.user_tag,
                        seq: msg.seq,
                    }))
                }
                Err(RingError::Empty) => continue,
                Err(e) => return Err(anyhow!("ipc try_recv: {:?}", e)),
            }
        }
        Ok(None)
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

    /// Block until a message arrives from `peer` specifically.
    /// Other peers' messages remain queued.
    pub fn await_from(&mut self, peer: usize, timeout: Option<Duration>) -> Result<IpcRecv> {
        if peer ==  self.host_id {
            return Err(anyhow!("ipc await_from: cannot wait on self"));
        }
        if peer >= self.n_hosts {
            return Err(anyhow!(
                "ipc await_from: peer={peer} out of range (n_hosts={})",
                self.n_hosts
            ));
        }

        let reader = self.readers[peer]
            .as_mut()
            .ok_or_else(||anyhow!("ipc await_from: peer={peer} reader missing"))?;

        let start = Instant::now();
        loop {
            match reader.try_pop() {
                Ok(bytes) => {
                    let msg: IpcMsg = unsafe { transmute(bytes) };
                    let obj_offset = if msg.obj_offset == IPC_NO_OFFSET {
                        None
                    } else {
                        Some(msg.obj_offset)
                    };
                    return Ok(IpcRecv {
                        sender_host: peer,
                        obj_offset,
                        user_tag: msg.user_tag,
                        seq: msg.seq,
                    })
                }
                Err(RingError::Empty) => {
                    if let Some(t) = timeout {
                        if start.elapsed() >= t {
                            return  Err(anyhow!("ipc await_from: timeout"));
                        }
                    }
                    std::hint::spin_loop();
                }
                Err(e) => return Err(anyhow!("ipc await_from: {:?}", e)),
            }
        }

    }

    /// Make progress on background work. v1: completion ring is unused, so
    /// this is a no-op. Returns the number of background events processed.
    pub fn progress(&mut self) -> usize {
        0
    }
}