use clap::Parser;
use log::{debug, error, info};
use shm_cxl::core::com::ipc::{CXLIpc, CXLIpcOptions};
use shm_cxl::core::host::{get_machine_id, set_machine_id};
use shm_cxl::core::utils::set_global_offset;
use shm_cxl::core::{CXLRBParams, Cacheline};
use shm_cxl::cxl_v2::CXLSizedObject;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::io::FromRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use std::{mem, thread};

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    /// How many CXL Hosts to expect
    #[arg(short, long, default_value_t = 3)]
    pub num_hosts: usize,

    #[arg(short, long, default_value_t = 128)]
    pub num_rb_capacity: usize,
    #[arg(short, long, default_value_t = 1024)]
    pub num_rb_slot_cize: usize,

    #[arg(short, long, default_value_t = 1)]
    pub num_rx_threads: usize, // NO
    #[arg(short, long, default_value_t = 1)]
    pub num_tx_threads: usize,

    #[arg(short, long, default_value_t = 1)]
    pub num_num_ipc_instances: usize,
}

// https://www.kernel.org/doc/html/latest/networking/tuntap.html

const IFF_TUN: i16 = 0x0001;
const IFF_NO_PI: i16 = 0x1000;
const TUNSETIFF: u64 = 0x400454ca;
const IFF_BUF: usize = 65536;

#[repr(C)]
struct IfReq {
    ifr_name: [u8; 16],
    ifr_flags: i16,
    _pad: [u8; 22],
}

fn tun_alloc(name: &str) -> std::io::Result<File> {
    let path = CString::new("/dev/net/tun").unwrap();
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR) };
    if fd < 0 {
        debug!("libc::open failed");
        return Err(std::io::Error::last_os_error());
    }

    let mut ifr: IfReq = unsafe { mem::zeroed() };
    let name_bytes = name.as_bytes();
    ifr.ifr_name[..name_bytes.len()].copy_from_slice(name_bytes);
    ifr.ifr_flags = IFF_TUN | IFF_NO_PI;

    let res = unsafe { libc::ioctl(fd, TUNSETIFF, &ifr) };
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

    // Alloc TUN
    let tun = tun_alloc("cxl").unwrap();
    println!("TUN created.");

    // Init CXL
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    set_global_offset(dev as u64);
    shm_cxl::utils::init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
    let machine_id = get_machine_id();

    let rb_config = CXLRBParams::default()
        .with_slot_size_cl(args.num_rb_slot_cize)
        .with_capacity(args.num_rb_capacity);
    let ipc_opts = CXLIpcOptions::default()
        .with_hosts(args.num_hosts)
        .with_ringbuffer_options(rb_config);

    // IPC
    let mut threads: Vec<JoinHandle<_>> = Vec::new();
    for instance_id in 0..args.num_num_ipc_instances {
        // Create IPC instance
        let base_cl_with_offset = unsafe { dev.add(ipc_opts.required_cachelines() * instance_id) };
        let ipc_base: u64 = if machine_id == 1 {
            CXLIpc::init(base_cl_with_offset, ipc_opts)
        } else {
            thread::sleep(Duration::from_secs(1));
            CXLIpc::from_cl_sync(base_cl_with_offset, ipc_opts).unwrap()
        }
        .get_base_cl() as u64;

        println!(
            "[{instance_id}] CXL IPC @ {} init done.",
            Cacheline::ptr_to_offset(base_cl_with_offset)
        );

        // -- Host to CXL
        let mut tun_reader = unsafe { File::from_raw_fd(libc::dup(tun.as_raw_fd())) };

        // Observing stats
        let tx_bytes_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let tx_packets_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let tx_spins_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));

        let tx_bytes = tx_bytes_obs.clone();
        let tx_packets = tx_packets_obs.clone();
        let tx_spins = tx_spins_obs.clone();

        let tx = std::thread::spawn(move || {
            set_machine_id(machine_id);
            let mut ipc =
                shm_cxl::core::com::ipc::CXLIpc::from_cl_sync(ipc_base as *mut Cacheline, ipc_opts)
                    .unwrap();
            let mut buf = [0u8; IFF_BUF];

            info!("[{instance_id}] Host to CXL ready.");

            loop {
                // Get a packet
                let packet_len = tun_reader.read(&mut buf).unwrap();

                // Get the destination IP address
                let target_host_id = buf[19] as u16;

                if target_host_id == machine_id {
                    // We drop messages that require loop back
                    continue;
                }

                let ip_slice = &buf[..packet_len];

                // Relay the packet
                loop {
                    match ipc.try_send_slice_to(target_host_id, ip_slice) {
                        Ok(_) => break,
                        Err(_err) => {
                            tx_spins.fetch_add(1, Ordering::Relaxed);
                            // Just retry
                        }
                    }
                }

                tx_bytes.fetch_add(packet_len as u64, Ordering::Relaxed);
                tx_packets.fetch_add(1, Ordering::Relaxed);
            }
        });
        threads.push(tx);

        // -- CXL to Host

        let mut tun_writer = unsafe { File::from_raw_fd(libc::dup(tun.as_raw_fd())) };

        let rx_bytes_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let rx_packets_obs: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));

        let rx_bytes = rx_bytes_obs.clone();
        let rx_packets = rx_packets_obs.clone();

        let rx = std::thread::spawn(move || {
            set_machine_id(machine_id);
            let mut ipc =
                shm_cxl::core::com::ipc::CXLIpc::from_cl_sync(ipc_base as *mut Cacheline, ipc_opts)
                    .unwrap();

            info!("[{instance_id}] CXL to Host ready.");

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
        threads.push(rx);

        let obs = thread::spawn(move || {
            let mut last_tx_bytes = 0;
            let mut last_tx_packets = 0;
            let mut last_tx_spins = 0;
            let mut last_rx_bytes = 0;
            let mut last_rx_packets = 0;
            loop {
                thread::sleep(Duration::from_secs(1));

                let tx_bytes = tx_bytes_obs.load(Ordering::Relaxed);
                let tx_packets = tx_packets_obs.load(Ordering::Relaxed);
                let tx_spins = tx_spins_obs.load(Ordering::Relaxed);

                let rx_bytes = rx_bytes_obs.load(Ordering::Relaxed);
                let rx_packets = rx_packets_obs.load(Ordering::Relaxed);

                if tx_packets - last_tx_packets != 0
                    || rx_bytes - last_rx_bytes != 0
                    || tx_spins - last_tx_spins != 0
                {
                    println!(
                        "[{instance_id}] | TX: {:.2} MB/s ({} pkt/s) spins/s: {} | RX: {:.2} MB/s ({} pkt/s)",
                        (tx_bytes - last_tx_bytes) as f64 / 1_000_000.0,
                        (tx_packets - last_tx_packets),
                        (tx_spins - last_tx_spins),
                        (rx_bytes - last_rx_bytes) as f64 / 1_000_000.0,
                        (rx_packets - last_rx_packets),
                    );
                }

                last_tx_bytes = tx_bytes;
                last_tx_packets = tx_packets;
                last_tx_spins = tx_spins;

                last_rx_bytes = rx_bytes;
                last_rx_packets = rx_packets;
            }
        });
        threads.push(obs);
    }

    for i in threads {
        i.join().unwrap();
    }
}
