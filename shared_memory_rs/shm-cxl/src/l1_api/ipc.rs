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

use crate::l0_api::cxl_primitives::{CXLSharedState, Cacheline};
use crate::l0_api::cxl_ring_buffer::{CXLRingBuffer, RingError};
use crate::l0_api::host::{self, PeerID, PeerMachineID};
use anyhow::{Result, anyhow};
use log::trace;
use std::mem::transmute;
use std::time::{Duration, Instant};

/// Sentinel meaning "this message has no accociated CXL object".
pub const IPC_NO_OFFSET: u64 = u64::MAX;

#[inline]
fn ring_index(src: usize, dst: usize, n: usize) -> usize {
    debug_assert!(src != dst && src < n && dst < n);
    src * (n - 1) + if dst > src { dst - 1 } else { dst }
}
#[inline]
fn ring_base_cl(ipc_base_cl: *mut Cacheline, src: usize, dst: usize, n: usize) -> *mut Cacheline {
    let idx = ring_index(src, dst, n) as isize;
    let stride =
        CXLRingBuffer::from_cl(ipc_base_cl).required_cxl_shared_state_cachelines() as isize;
    unsafe { ipc_base_cl.offset(idx * stride) }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IpcMsg {
    pub obj_offset: u64,
    pub user_tag: u64,
    /// Application-defined semantic tag.
    pub seq: u64,
    pub _reserved: [u8; 40],
}
const _: () = assert!(std::mem::size_of::<IpcMsg>() == 64);

/// what the receiver gets from "await_msg"
#[derive(Clone, Copy, Debug)]
pub struct IpcRecv {
    pub sender_host: PeerMachineID,
    pub obj_offset: Option<u64>,
    pub user_tag: u64,
    pub seq: u64,
}

///
pub struct IpcEndpoint {
    state: *mut Cacheline,

    n_hosts: u16,

    writers: Vec<Option<CXLRingBuffer>>,
    readers: Vec<Option<CXLRingBuffer>>,
    rr_cursor: usize,
    /// Round-robin cursor for fairness across multiple peers.
    seq: u64,
}

impl IpcEndpoint {
    /// Creates the Endpoint using `cl` assuming that all shared state has already been created.
    pub fn from_cl(cl: *mut Cacheline) -> Self {
        let host_id = PeerID::whoami().machine_id;

        let n_hosts = 4;

        let mut writers: Vec<Option<CXLRingBuffer>> = (0..n_hosts).map(|_| None).collect();
        let mut readers: Vec<Option<CXLRingBuffer>> = (0..n_hosts).map(|_| None).collect();

        for peer in 0..n_hosts {
            if peer == host_id {
                continue;
            }
            let w_base = ring_base_cl(cl, host_id.into(), peer.into(), n_hosts.into());
            let r_base = ring_base_cl(cl, peer.into(), host_id.into(), n_hosts.into());
            writers[peer as usize] = Some(CXLRingBuffer::from_cl(w_base));
            readers[peer as usize] = Some(CXLRingBuffer::from_cl(r_base));
        }

        IpcEndpoint {
            state: cl,
            n_hosts,
            writers,
            readers,
            rr_cursor: 0,
            seq: 0,
        }
    }

    /// Creates all necessary data structure for the given number of `n_hosts` starting at `base`.
    pub fn init(base: *mut Cacheline, n_hosts: PeerMachineID) -> Result<Self> {
        assert!(n_hosts >= 2, "ipc: n_hosts must be >= 2, got {n_hosts}");

        let mut writers: Vec<Option<CXLRingBuffer>> = (0..n_hosts).map(|_| None).collect();
        let mut readers: Vec<Option<CXLRingBuffer>> = (0..n_hosts).map(|_| None).collect();

        // Create all rings
        let host_id = PeerID::whoami().machine_id;
        for src in 0..n_hosts {
            for dst in 0..n_hosts {
                if src == dst {
                    continue;
                }
                let rb_base = ring_base_cl(base, src.into(), dst.into(), n_hosts.into());
                let rb = CXLRingBuffer::init(
                    rb_base,
                    &PeerID::from_machine_id(src),
                    &PeerID::from_machine_id(dst),
                );
                if src == host_id {
                    readers.push(Some(rb));
                } else if dst == host_id {
                    writers.push(Some(rb));
                }
            }
        }

        Ok(IpcEndpoint {
            state: base,
            n_hosts,
            writers,
            readers,
            rr_cursor: 0,
            seq: 0,
        })
    }

    /// Send a message to the `target_host`
    ///
    /// 'obj_offset = None' - pure notification.
    /// 'obj_offset= Some(o)' - peer can resolve 'o' against the CXL base
    pub fn send_to(&mut self, target_host: u16, obj_offset: Option<u64>, user_tag: u64) -> Result<()> {
        trace!("IPC::send {target_host} {user_tag}");
        if target_host == host::MACHINE_ID_INVALID {
            return Err(anyhow!("ipc send: cannot send invalid machine id"));
        }
        if target_host == PeerID::whoami().machine_id {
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

        let msg_as_cl: Cacheline = unsafe { transmute(msg) };

        let writer = self.writers[target_host as usize]
            .as_mut()
            .expect("writer slot populated for valid target");
        match writer.try_push(&msg_as_cl) {
            Ok(()) => {
                self.seq = self.seq.wrapping_add(1);
                Ok(())
            }
            Err(RingError::Full) => Err(anyhow!(
                "ipc send: inbox[{}->{}] full",
                PeerID::whoami().machine_id,
                target_host
            )),
            Err(e) => Err(anyhow!("ipc send: {:?}", e)),
        }
    }

    /// Block until a message arrives from `peer` specifically.
    /// Other peers' messages remain queued.
    pub fn await_from(
        &mut self,
        peer: PeerMachineID,
        timeout: Option<Duration>,
    ) -> Result<IpcRecv> {
        if peer == PeerID::whoami().machine_id {
            return Err(anyhow!("ipc await_from: cannot wait on self"));
        }
        if peer >= self.n_hosts {
            return Err(anyhow!(
                "ipc await_from: peer={peer} out of range (n_hosts={})",
                self.n_hosts
            ));
        }

        let reader = self.readers[peer as usize]
            .as_mut()
            .ok_or_else(|| anyhow!("ipc await_from: peer={peer} reader missing"))?;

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
                    });
                }
                Err(RingError::Empty) => {
                    if let Some(t) = timeout {
                        if start.elapsed() >= t {
                            return Err(anyhow!("ipc await_from: timeout"));
                        }
                    }
                    std::hint::spin_loop();
                }
                Err(e) => return Err(anyhow!("ipc await_from: {:?}", e)),
            }
        }
    }

    ///  Non-blocking. Polls all inbox readers round-robin.
    pub fn try_recv_any(&mut self) -> Result<Option<IpcRecv>> {
        trace!("IPC::try_recv ");
        let n = self.n_hosts as usize;
        for i in 0..n {
            let peer = (self.rr_cursor + i) % n;
            if peer as u16 == PeerID::whoami().machine_id {
                continue;
            }
            let reader = match self.readers[peer].as_mut() {
                Some(r) => r,
                None => continue,
            };
            match reader.try_pop() {
                Ok(bytes) => {
                    self.rr_cursor = (peer + 1) % n;
                    let msg: IpcMsg = unsafe { transmute(bytes) };
                    let obj_offset = if msg.obj_offset == IPC_NO_OFFSET {
                        None
                    } else {
                        Some(msg.obj_offset)
                    };
                    return Ok(Some(IpcRecv {
                        sender_host: peer as PeerMachineID,
                        obj_offset,
                        user_tag: msg.user_tag,
                        seq: msg.seq,
                    }));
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
            if let Some(r) = self.try_recv_any()? {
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
}

unsafe impl Send for IpcEndpoint {}

impl CXLSharedState for IpcEndpoint {
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // How many directed inbox rings are needed for "n_hosts" hosts.
        // N * (N-1)
        let rings_needed = (self.n_hosts * (self.n_hosts.saturating_sub(1))) as usize;

        (rings_needed * 20) as usize // TODO
    }
}

#[cfg(test)]
mod test {
    use crate::l0_api::cxl_ring_buffer::RING_CAPACITY;
    use crate::l0_api::host;
    use crate::l0_api::host::PeerID;
    use crate::l1_api::ipc::Cacheline;
    use crate::l1_api::ipc::IpcEndpoint;
    use crate::utils::open_test_cxl_dev;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn base() {
        let (base, _) = open_test_cxl_dev();

        let hosts = 3;

        let ie = IpcEndpoint::init(base, hosts).unwrap();

        let base_ptr = base as usize;
        let mut threads = vec![];
        for i in 0..hosts {
            threads.push(thread::spawn(move || {
                host::set_machine_id(i + 1);
                let my_id = PeerID::whoami();

                let mut my_ipc_ep = IpcEndpoint::from_cl(base_ptr as *mut Cacheline);

                // Send a message to all
                for i in 0..hosts {
                    let target_machine = PeerID::from_machine_id(i + 1);
                    let res = my_ipc_ep.send_to(target_machine.machine_id, None, target_machine.machine_id as u64);
                    if target_machine.eq(&my_id) {
                        // should result in an error
                        assert!(res.is_err());
                    } else {
                        res.unwrap();
                    }
                }

                // Check that we recieved a message from all
                for i in 0..hosts {
                    let target_machine = PeerID::from_machine_id(i + 1);
                    let res = my_ipc_ep.await_from(target_machine.machine_id, None);
                    if target_machine.eq(&my_id) {
                        // should result in an error
                        assert!(res.is_err());
                    } else {
                        let res_msg = res.unwrap();
                        assert_eq!(res_msg.user_tag, target_machine.machine_id as u64);
                    }
                }
            }));
        }
        for i in threads {
            i.join().unwrap();
        }
    }

    /*
    const N: usize = 3;

    fn setup() -> (IpcEndpoint, IpcEndpoint, IpcEndpoint) {
        let (base, _) = open_test_cxl_dev();
        let pds = PersistantDataStructs::load(base as *mut Cacheline, true);
        let ep0 = IpcEndpoint::init(&pds, 0, N, true).unwrap();
        let ep1 = IpcEndpoint::init(&pds, 1, N, false).unwrap();
        let ep2 = IpcEndpoint::init(&pds, 2, N, false).unwrap();
        (ep0, ep1, ep2)
    }

    #[test]
    fn ipc3_directed_send() {
        let (mut ep0, mut ep1, mut ep2) = setup();

        ep0.send(1, None, 0xA).unwrap();
        ep0.send(2, None, 0xB).unwrap();
        ep1.send(2, None, 0xC).unwrap();

        let r1 = ep1.await_msg(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(r1.sender_host, 0);
        assert_eq!(r1.user_tag, 0xA);

        let r2a = ep2.await_msg(Some(Duration::from_secs(2))).unwrap();
        let r2b = ep2.await_msg(Some(Duration::from_secs(2))).unwrap();
        let got: std::collections::BTreeSet<(usize, u64)> = [
            (r2a.sender_host, r2a.user_tag),
            (r2b.sender_host, r2b.user_tag),
        ]
        .into();
        let want: std::collections::BTreeSet<(usize, u64)> = [(0, 0xB), (1, 0xC)].into();
        assert_eq!(got, want);
    }

    #[test]
    fn ipc_self_send_rejected() {
        let (mut ep0, _ep1, _ep2) = setup();
        assert!(ep0.send(0, None, 1).is_err());
        assert!(ep0.send(99, None, 1).is_err());
    }

    #[test]
    fn ipc_three_way_relay() {
        // A -> B -> C -> A
        let (mut ep0, mut ep1, mut ep2) = setup();
        ep0.send(1, Some(0x1000), 0xAA).unwrap();
        let r_b = ep1.await_msg(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r_b.sender_host, 0);
        assert_eq!(r_b.obj_offset, Some(0x1000));
        assert_eq!(r_b.user_tag, 0xAA);
        ep1.send(2, Some(0x2000), 0xBB).unwrap();
        let r_c = ep2.await_msg(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r_c.sender_host, 1);
        assert_eq!(r_c.obj_offset, Some(0x2000));
        ep2.send(0, Some(0x3000), 0xCC).unwrap();
        let r_a = ep0.await_msg(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r_a.sender_host, 2);
        assert_eq!(r_a.obj_offset, Some(0x3000));
        assert_eq!(r_a.user_tag, 0xCC);
    }

    #[test]
    fn ipc_await_from_specific() {
        let (mut ep0, mut ep1, mut ep2) = setup();
        ep1.send(0, None, 0xB).unwrap();
        ep2.send(0, None, 0xC).unwrap();
        // Drain peer 2 first even though peer 1's message arrived first in absolute time.
        let r2 = ep0.await_from(2, Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r2.sender_host, 2);
        assert_eq!(r2.user_tag, 0xC);
        let r1 = ep0.await_from(1, Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r1.sender_host, 1);
        assert_eq!(r1.user_tag, 0xB);
    }

    #[test]
    fn ipc_queue_full_per_pair() {
        let (mut ep0, mut ep1, _ep2) = setup();
        for i in 0..RING_CAPACITY as u64 {
            ep0.send(1, None, i).unwrap();
        }
        // 0 -> 1 ring is full now.
        assert!(ep0.send(1, None, 9999).is_err());
        // But 0 -> 2 must still be empty and usable.
        ep0.send(2, None, 1234).unwrap();
        for i in 0..RING_CAPACITY as u64 {
            let r = ep1.await_msg(Some(Duration::from_secs(1))).unwrap();
            assert_eq!(r.user_tag, i);
        }
    }

    #[test]
    fn ipc_no_msg_returns_none() {
        let (mut ep0, mut ep1, mut ep2) = setup();

        assert!(matches!(ep0.try_recv(), Ok(None)));
        assert!(matches!(ep1.try_recv(), Ok(None)));
        assert!(matches!(ep2.try_recv(), Ok(None)));

        ep1.send(0, None, 1).unwrap();
        let r = ep0.try_recv().unwrap();
        assert!(r.is_some());

        assert!(matches!(ep0.try_recv(), Ok(None))); // empty after drain
    }
    */
}
