//! Integration tests for IpcEndpoint with N=3 hosts.
//! Requires /dev/dax0.0. Run with `--test-threads=1`.
use std::time::Duration;

use shm_cxl::l0_api::primitives::Cacheline;
use shm_cxl::l0_api::ring_buffer::RING_CAPACITY;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::l1_api::ipc::{IpcEndpoint, ipc_bytes_needed};
use shm_cxl::utils::open_test_cxl_dev;

const N: usize = 3;

fn setup() -> (IpcEndpoint, IpcEndpoint, IpcEndpoint) {
    let (base, _) = open_test_cxl_dev();
    let pds = PersistantDataStructs::load(base as *mut Cacheline, true);
    let ep0 = unsafe { IpcEndpoint::open(&pds, 0, N, true).unwrap() };
    let ep1 = unsafe { IpcEndpoint::open(&pds, 1, N, false).unwrap() };
    let ep2 = unsafe { IpcEndpoint::open(&pds, 2, N, false).unwrap() };
    (ep0, ep1, ep2)
}

#[test]
fn ipc_fits() {
    let (base, _) = open_test_cxl_dev();
    let pds = PersistantDataStructs::load(base as *mut Cacheline, true);
    assert!(
        pds.ipc_base_len() >= ipc_bytes_needed(N),
        "ipc_base too small: {} < {}",
        pds.ipc_base_len(),
        ipc_bytes_needed(N)
    );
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
    let got: std::collections::BTreeSet<(usize, u64)> =
      [(r2a.sender_host, r2a.user_tag), (r2b.sender_host, r2b.user_tag)].into();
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