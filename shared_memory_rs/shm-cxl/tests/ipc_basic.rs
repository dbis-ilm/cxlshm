use std::time::Duration;

use shm_cxl::l0_api::primitives::Cacheline;
use shm_cxl::l0_api::ring_buffer::RING_CAPACITY;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::l1_api::ipc::IpcEndpoint;
use shm_cxl::utils::open_test_cxl_dev;


fn setup() -> (IpcEndpoint, IpcEndpoint) {
    let (base, _size) = open_test_cxl_dev();
    let pds = PersistantDataStructs::load(base as *mut Cacheline, true);
    let ep0 = unsafe { IpcEndpoint::open(&pds, 0, true).unwrap() };
    let ep1 = unsafe { IpcEndpoint::open(&pds, 1, false).unwrap() };
    (ep0, ep1)
}


/// Verifies that a pure notification (no payload offset) can be sent from
/// host 0 to host 1 over the real mmap'd CXL/DAX region and received intact.
#[test]
fn ipc_inline_ping() {
    let (mut ep0, mut ep1) = setup();
    ep0.send(None, 0xCAFE_BABE).unwrap();
    let r = ep1.await_msg(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(r.sender_host, 0);
    assert_eq!(r.obj_offset, None);
    assert_eq!(r.user_tag, 0xCAFE_BABE);
    assert_eq!(r.seq, 0);
}

#[test]
fn ipc_offset_ping() {
    let (mut ep0, mut ep1) = setup();
    let fake_offset: u64 = 0x1_0000;
    ep0.send(Some(fake_offset), 7).unwrap();
    let r = ep1.await_msg(Some(Duration::from_secs(2))).unwrap();
    assert_eq!(r.obj_offset, Some(fake_offset));
    assert_eq!(r.user_tag, 7);
}

#[test]
fn ipc_queue_full_then_drain() {
    let (mut ep0, mut ep1) = setup();

    // Fill ep1's inbox to capacity.
    for i in 0..RING_CAPACITY as u64 {
        ep0.send(None, i ).unwrap();
    }

    // One more must fail.
    assert!(ep0.send(None, 9999).is_err(), "queue show be full");

    // Drain – sequence numbers must come back in order.
    for i in 0..RING_CAPACITY as u64 {
        let r = ep1.await_msg(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(r.user_tag, i);
        assert_eq!(r.seq, i);
    }

    // Now space again.
    ep0.send(None, 12345).unwrap();
    let r = ep1.await_msg(Some(Duration::from_secs(1))).unwrap();
    assert_eq!(r.user_tag, 12345);
}

/// Verifies that both endpoints can send to each other over the shared CXL
/// mapping and that each side receives the peer's message on the correct ring.
#[test]
fn ipc_bidirectional() {
    let (mut ep0, mut ep1) = setup();

    ep0.send(None, 0xA).unwrap();
    ep1.send(None, 0xB).unwrap();

    let to1 = ep1.await_msg(Some(Duration::from_secs(1))).unwrap();
    let to0 = ep0.await_msg(Some(Duration::from_secs(1))).unwrap();
    assert_eq!(to1.sender_host, 0);
    assert_eq!(to1.user_tag, 0xA);
    assert_eq!(to0.sender_host, 1);
    assert_eq!(to0.user_tag, 0xB);
}


#[test]
fn ipc_no_msg_returns_none() {
    let (mut ep0, mut ep1) = setup();
    assert!(matches!(ep0.try_recv(), Ok(None)));
    ep0.send(None, 1).unwrap();
    let r = ep1.try_recv().unwrap();
    assert!(r.is_some());
    assert!(matches!(ep1.try_recv(), Ok(None))); // empty after drain
}
