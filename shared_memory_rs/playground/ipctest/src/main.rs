use std::env;
use std::time::{Duration, Instant};

use shm_cxl::cxl_write;
use shm_cxl::l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline};
use shm_cxl::l0_api::cxl_ring_buffer::RING_CAPACITY;
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::l1_api::ipc::IpcEndpoint;
use shm_cxl::utils::open_test_cxl_dev;

// ─── bootstrap region: 16 cachelines at byte offset 64 KiB ───
const BOOT_BASE_CL: isize = 1024;

mod slot {
    pub const PDS_READY:        isize = 0;  // host0 -> host1
    pub const RING_READY:       isize = 1;  // host0 -> host1
    pub const HOST1_DONE:       isize = 2;  // host1 -> host0  (ping/offset)
    pub const BIDI_H0_SENT:     isize = 3;  // host0 -> host1
    pub const BIDI_H1_SENT:     isize = 4;  // host1 -> host0
    pub const BIDI_H0_DONE:     isize = 5;  // host0 -> host1
    pub const BIDI_H1_DONE:     isize = 6;  // host1 -> host0
    pub const DRAIN_BUF_FULL:   isize = 7;  // host0 -> host1
    pub const DRAIN_FIRST_16:   isize = 8;  // host1 -> host0
    pub const DRAIN_LAST_DONE:  isize = 9;  // host1 -> host0
}

mod sig {
    pub const PDS_READY:        u64 = 0xB001_0000_0000_0001;
    pub const RING_READY:       u64 = 0xB001_0000_0000_0002;
    pub const HOST1_DONE:       u64 = 0xB001_0000_0000_0003;
    pub const BIDI_H0_SENT:     u64 = 0xB001_0000_0000_0004;
    pub const BIDI_H1_SENT:     u64 = 0xB001_0000_0000_0005;
    pub const BIDI_H0_DONE:     u64 = 0xB001_0000_0000_0006;
    pub const BIDI_H1_DONE:     u64 = 0xB001_0000_0000_0007;
    pub const DRAIN_BUF_FULL:   u64 = 0xB001_0000_0000_0008;
    pub const DRAIN_FIRST_16:   u64 = 0xB001_0000_0000_0009;
    pub const DRAIN_LAST_DONE:  u64 = 0xB001_0000_0000_000A;
}

const BARRIER_TIMEOUT: Duration = Duration::from_secs(30);

fn boot(base: *mut Cacheline, s: isize) -> *mut Cacheline {
    unsafe { base.offset(BOOT_BASE_CL + s) }
}

fn signal(cl: *mut Cacheline, v: u64) {
    cxl_write!((cl, v));
}

fn wait_for(cl: *mut Cacheline, want: u64, label: &str) {
    let start = Instant::now();
    loop {
        let c = cxl_read_cacheline(cl);
        if c.d[0] == want {
            println!("[boot] {label} ok after {:?}", start.elapsed());
            return;
        }
        if start.elapsed() > BARRIER_TIMEOUT {
            panic!("[boot] {label} TIMEOUT; saw 0x{:x}", c.d[0]);
        }
        std::hint::spin_loop();
    }
}

// ─── handshake ───

fn open_init(base: *mut Cacheline) -> IpcEndpoint {
    for s in 0..16 {
        signal(boot(base, s), 0);
    }
    println!("[init] bootstrap region cleared");

    let pds = PersistantDataStructs::load(base, true);
    println!("[init] PDS::load(true) done");
    signal(boot(base, slot::PDS_READY), sig::PDS_READY);

    let ep = IpcEndpoint::init(&pds, 0, true).unwrap();
    println!("[init] IpcEndpoint(0, init=true) opened");
    signal(boot(base, slot::RING_READY), sig::RING_READY);
    ep
}

fn open_follower(base: *mut Cacheline) -> IpcEndpoint {
    wait_for(boot(base, slot::PDS_READY), sig::PDS_READY, "pds_ready");
    let pds = PersistantDataStructs::load(base, false);
    println!("[fol] PDS::load(false) done");

    wait_for(boot(base, slot::RING_READY), sig::RING_READY, "ring_ready");
    let ep = IpcEndpoint::init(&pds, 1, false).unwrap();
    println!("[fol] IpcEndpoint(1, init=false) opened");
    ep
}

// ─── scenarios ───

fn ping_init(base: *mut Cacheline, mut ep: IpcEndpoint) {
    ep.send(None, 0xCAFE_BABE).unwrap();
    println!("[init] sent tag=0xCAFE_BABE");
    wait_for(boot(base, slot::HOST1_DONE), sig::HOST1_DONE, "host1_done");
    println!("[init] ping PASS");
}

fn ping_follower(base: *mut Cacheline, mut ep: IpcEndpoint) {
    let r = ep.await_msg(Some(Duration::from_secs(30))).unwrap();
    println!("[fol] recv sender={}, tag=0x{:x}, seq={}, off={:?}",
        r.sender_host, r.user_tag, r.seq, r.obj_offset);
    assert_eq!(r.sender_host, 0);
    assert_eq!(r.user_tag, 0xCAFE_BABE);
    assert_eq!(r.seq, 0);
    assert!(r.obj_offset.is_none());
    signal(boot(base, slot::HOST1_DONE), sig::HOST1_DONE);
    println!("[fol] ping PASS");
}

fn offset_init(base: *mut Cacheline, mut ep: IpcEndpoint) {
    ep.send(Some(0x1_0000), 7).unwrap();
    println!("[init] sent offset=0x1_0000 tag=7");
    wait_for(boot(base, slot::HOST1_DONE), sig::HOST1_DONE, "host1_done");
    println!("[init] offset PASS");
}

fn offset_follower(base: *mut Cacheline, mut ep: IpcEndpoint) {
    let r = ep.await_msg(Some(Duration::from_secs(30))).unwrap();
    println!("[fol] recv sender={}, tag=0x{:x}, seq={}, off={:?}",
        r.sender_host, r.user_tag, r.seq, r.obj_offset);
    assert_eq!(r.obj_offset, Some(0x1_0000));
    assert_eq!(r.user_tag, 7);
    signal(boot(base, slot::HOST1_DONE), sig::HOST1_DONE);
    println!("[fol] offset PASS");
}

fn bidi_init(base: *mut Cacheline, mut ep: IpcEndpoint) {
    ep.send(None, 0xA).unwrap();
    println!("[init] sent 0xA");
    signal(boot(base, slot::BIDI_H0_SENT), sig::BIDI_H0_SENT);
    wait_for(boot(base, slot::BIDI_H1_SENT), sig::BIDI_H1_SENT, "h1_sent");

    let r = ep.await_msg(Some(Duration::from_secs(30))).unwrap();
    println!("[init] recv sender={}, tag=0x{:x}", r.sender_host, r.user_tag);
    assert_eq!(r.sender_host, 1);
    assert_eq!(r.user_tag, 0xB);

    signal(boot(base, slot::BIDI_H0_DONE), sig::BIDI_H0_DONE);
    wait_for(boot(base, slot::BIDI_H1_DONE), sig::BIDI_H1_DONE, "h1_done");
    println!("[init] bidi PASS");
}

fn bidi_follower(base: *mut Cacheline, mut ep: IpcEndpoint) {
    ep.send(None, 0xB).unwrap();
    println!("[fol] sent 0xB");
    signal(boot(base, slot::BIDI_H1_SENT), sig::BIDI_H1_SENT);
    wait_for(boot(base, slot::BIDI_H0_SENT), sig::BIDI_H0_SENT, "h0_sent");

    let r = ep.await_msg(Some(Duration::from_secs(30))).unwrap();
    println!("[fol] recv sender={}, tag=0x{:x}", r.sender_host, r.user_tag);
    assert_eq!(r.sender_host, 0);
    assert_eq!(r.user_tag, 0xA);

    wait_for(boot(base, slot::BIDI_H0_DONE), sig::BIDI_H0_DONE, "h0_done");
    signal(boot(base, slot::BIDI_H1_DONE), sig::BIDI_H1_DONE);
    println!("[fol] bidi PASS");
}

fn drain_init(base: *mut Cacheline, mut ep: IpcEndpoint) {
    for i in 0..RING_CAPACITY as u64 {
        ep.send(None, i).unwrap();
    }
    println!("[init] sent {} messages", RING_CAPACITY);

    assert!(ep.send(None, 9999).is_err(),
        "{}-th send must fail with Full", RING_CAPACITY + 1);
    println!("[init] verified overflow send returns Full");

    signal(boot(base, slot::DRAIN_BUF_FULL), sig::DRAIN_BUF_FULL);
    wait_for(boot(base, slot::DRAIN_FIRST_16), sig::DRAIN_FIRST_16, "first16");

    ep.send(None, 12345).unwrap();
    println!("[init] sent final tag=12345");

    wait_for(boot(base, slot::DRAIN_LAST_DONE), sig::DRAIN_LAST_DONE, "last_done");
    println!("[init] drain PASS");
}

fn drain_follower(base: *mut Cacheline, mut ep: IpcEndpoint) {
    wait_for(boot(base, slot::DRAIN_BUF_FULL), sig::DRAIN_BUF_FULL, "buf_full");

    for i in 0..RING_CAPACITY as u64 {
        let r = ep.await_msg(Some(Duration::from_secs(10))).unwrap();
        assert_eq!(r.user_tag, i, "tag mismatch at {i}");
        assert_eq!(r.seq, i, "seq mismatch at {i}");
    }
    println!("[fol] drained {} messages in seq order", RING_CAPACITY);

    signal(boot(base, slot::DRAIN_FIRST_16), sig::DRAIN_FIRST_16);

    let r = ep.await_msg(Some(Duration::from_secs(10))).unwrap();
    assert_eq!(r.user_tag, 12345);
    println!("[fol] got final tag=12345 seq={}", r.seq);

    signal(boot(base, slot::DRAIN_LAST_DONE), sig::DRAIN_LAST_DONE);
    println!("[fol] drain PASS");
}

// ─── main ───

fn main() {
    let mut role: Option<String> = None;
    let mut scenario: String = "ping".into();

    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(r) = a.strip_prefix("--role=") {
            role = Some(r.to_string());
        } else if a == "--role" {
            role = it.next();
        } else {
            scenario = a;
        }
    }
    let role = role.expect("must pass --role=init or --role=follower");
    let (base, _) = open_test_cxl_dev();
    println!("[{role}] mapped base={:p}, scenario={scenario}", base);

    let ep = match role.as_str() {
        "init"     => open_init(base),
        "follower" => open_follower(base),
        _ => panic!("role must be 'init' or 'follower'"),
    };

    match (role.as_str(), scenario.as_str()) {
        ("init",     "ping")   => ping_init(base, ep),
        ("follower", "ping")   => ping_follower(base, ep),
        ("init",     "offset") => offset_init(base, ep),
        ("follower", "offset") => offset_follower(base, ep),
        ("init",     "bidi")   => bidi_init(base, ep),
        ("follower", "bidi")   => bidi_follower(base, ep),
        ("init",     "drain")  => drain_init(base, ep),
        ("follower", "drain")  => drain_follower(base, ep),
        (r, s) => panic!("unsupported (role={r}, scenario={s})"),
    }
}
