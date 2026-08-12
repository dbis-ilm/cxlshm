use clap::Parser;
use log::{debug, error, info};
use shm_cxl::core::com::ipc::CXLIpc;
use shm_cxl::core::host::{get_machine_id, set_machine_id};
use shm_cxl::core::utils::set_global_offset;
use shm_cxl::core::{CXLRBParams, Cacheline};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::io::FromRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::{mem, thread};

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    /// How many CXL Hosts to expect
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,

    /// Number of parallel forwarding queues/threads. Each queue is an
    /// independent multi-queue tun fd + its own CXL ring set, so forwarding
    /// scales across cores (a single thread caps at ~one core's CXL bandwidth).
    #[arg(short, long, default_value_t = 4)]
    pub queues: usize,
}

// https://www.kernel.org/doc/html/latest/networking/tuntap.html

const IFF_TUN: i16 = 0x0001;
const IFF_NO_PI: i16 = 0x1000;
const IFF_MULTI_QUEUE: i16 = 0x0100;
const TUNSETIFF: u64 = 0x400454ca;
const IFF_BUF: usize = 65536;
// Cachelines reserved at the device base for host-id discovery before the IPC
// ring sets begin.
const DISCOVERY_RESERVE_CL: isize = 65536;

#[repr(C)]
struct IfReq {
    ifr_name: [u8; 16],
    ifr_flags: i16,
    _pad: [u8; 22],
}

fn tun_alloc(name: &str, multi_queue: bool) -> std::io::Result<File> {
    let path = CString::new("/dev/net/tun").unwrap();
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR) };
    if fd < 0 {
        debug!("libc::open failed");
        return Err(std::io::Error::last_os_error());
    }

    let mut ifr: IfReq = unsafe { mem::zeroed() };
    let name_bytes = name.as_bytes();
    ifr.ifr_name[..name_bytes.len()].copy_from_slice(name_bytes);
    ifr.ifr_flags = IFF_TUN | IFF_NO_PI | if multi_queue { IFF_MULTI_QUEUE } else { 0 };

    let res = unsafe { libc::ioctl(fd, TUNSETIFF as _, &ifr) };
    if res < 0 {
        debug!("libc::ioctl failed");
        unsafe { libc::close(fd) };
        return Err(std::io::Error::last_os_error());
    }

    Ok(unsafe { File::from_raw_fd(fd) })
}

fn main() {
    let _ = env_logger::try_init();

    let args = Cli::parse();
    println!("Args: {args:?}");

    let nq = args.queues.max(1);

    // Alloc `nq` multi-queue TUN fds on the same `cxl` interface. The kernel
    // hashes each flow to one queue consistently, so a flow stays on one
    // (thread, ring) end to end and stays in order.
    let tuns: Vec<File> = (0..nq)
        .map(|_| tun_alloc("cxl", nq > 1).unwrap())
        .collect();
    println!("TUN created ({nq} queues).");

    // Init CXL
    let (dev, _size) = shm_cxl::utils::open_test_cxl_dev();
    set_global_offset(dev as u64);
    shm_cxl::utils::init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
    let machine_id = get_machine_id();
    println!("machine_id={machine_id}");

    // One independent IPC ring set per queue, laid out back-to-back after the
    // discovery region.
    let params = CXLRBParams::default().with_slot_size_cl(2048);
    let stride = CXLIpc::required_cachelines(args.num_hosts, &params) as isize;
    let bases: Vec<*mut Cacheline> = (0..nq)
        .map(|q| unsafe { dev.offset(DISCOVERY_RESERVE_CL + q as isize * stride) })
        .collect();

    if machine_id == 1 {
        for &b in &bases {
            CXLIpc::init(b, args.num_hosts, Some(params));
        }
    } else {
        thread::sleep(Duration::from_secs(1));
    }
    println!("CXL init done ({nq} ring sets).");

    // Observing stats (aggregated across queues)
    let tx_bytes_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let tx_packets_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let tx_spins_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let rx_bytes_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let rx_packets_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));

    for q in 0..nq {
        let base = bases[q] as u64;

        // Host -> CXL (one thread per queue)
        let tun_r_fd = unsafe { libc::dup(tuns[q].as_raw_fd()) };
        let tx_bytes = tx_bytes_obs.clone();
        let tx_packets = tx_packets_obs.clone();
        let tx_spins = tx_spins_obs.clone();
        std::thread::spawn(move || {
            set_machine_id(machine_id);
            let mut ipc = CXLIpc::from_cl_sync(base as *mut Cacheline).unwrap();
            let mut tun_reader = unsafe { File::from_raw_fd(tun_r_fd) };
            let mut buf = [0u8; IFF_BUF];
            info!("Host to CXL ready (queue {q}).");
            loop {
                let packet_len = tun_reader.read(&mut buf).unwrap();
                let target_host_id = buf[19] as u16;
                if target_host_id == machine_id {
                    continue;
                }
                let ip_slice = &buf[..packet_len];
                loop {
                    match ipc.try_send_slice_to(target_host_id, ip_slice) {
                        Ok(_) => break,
                        Err(_err) => {
                            tx_spins.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                tx_bytes.fetch_add(packet_len as u64, Ordering::Relaxed);
                tx_packets.fetch_add(1, Ordering::Relaxed);
            }
        });

        // CXL -> Host (one thread per queue)
        let tun_w_fd = unsafe { libc::dup(tuns[q].as_raw_fd()) };
        let rx_bytes = rx_bytes_obs.clone();
        let rx_packets = rx_packets_obs.clone();
        std::thread::spawn(move || {
            set_machine_id(machine_id);
            let mut ipc = CXLIpc::from_cl_sync(base as *mut Cacheline).unwrap();
            let mut tun_writer = unsafe { File::from_raw_fd(tun_w_fd) };
            info!("CXL to Host ready (queue {q}).");
            loop {
                match ipc.await_any_slice(None) {
                    Ok(packet) => {
                        let buf = packet.1.as_slice();
                        tun_writer.write_all(buf).unwrap();
                        rx_bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
                        rx_packets.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(err) => error!("await_any_slice: {err}"),
                }
            }
        });
    }

    let mut last_tx_bytes = 0;
    let mut last_tx_packets = 0;
    let mut last_tx_spins = 0;
    let mut last_rx_bytes = 0;
    let mut last_rx_packets = 0;
    loop {
        thread::sleep(Duration::from_secs(2));

        let tx_bytes = tx_bytes_obs.load(Ordering::Relaxed);
        let tx_packets = tx_packets_obs.load(Ordering::Relaxed);
        let tx_spins = tx_spins_obs.load(Ordering::Relaxed);

        let rx_bytes = rx_bytes_obs.load(Ordering::Relaxed);
        let rx_packets = rx_packets_obs.load(Ordering::Relaxed);

        println!(
            "TX: {:.2} MB/s ({} pkt/s) spins/s: {} | RX: {:.2} MB/s ({} pkt/s)",
            (tx_bytes - last_tx_bytes) as f64 / 2.0 / 1_000_000.0,
            (tx_packets - last_tx_packets) / 2,
            (tx_spins - last_tx_spins) / 2,
            (rx_bytes - last_rx_bytes) as f64 / 2.0 / 1_000_000.0,
            (rx_packets - last_rx_packets) / 2,
        );

        last_tx_bytes = tx_bytes;
        last_tx_packets = tx_packets;
        last_tx_spins = tx_spins;

        last_rx_bytes = rx_bytes;
        last_rx_packets = rx_packets;
    }
}
