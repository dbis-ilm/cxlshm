use clap::Parser;
use log::error;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::set_machine_id;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::mem;
use std::os::unix::io::FromRawFd;
use etherparse::Ipv4Header;
use std::sync::Arc;

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    /// How many CXL Hosts to expect
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,
}

// https://www.kernel.org/doc/html/latest/networking/tuntap.html

const IFF_TUN: i16 = 0x0001;
const IFF_NO_PI: i16 = 0x1000;
const TUNSETIFF: u64 = 0x400454ca;
const IFF_MTU: usize = 65535;
const IFF_BUF: usize = 65535;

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
        return Err(std::io::Error::last_os_error());
    }

    let mut ifr: IfReq = unsafe { mem::zeroed() };
    let name_bytes = name.as_bytes();
    ifr.ifr_name[..name_bytes.len()].copy_from_slice(name_bytes);
    ifr.ifr_flags = IFF_TUN | IFF_NO_PI;

    let res = unsafe { libc::ioctl(fd, TUNSETIFF, &ifr) };
    if res < 0 {
        unsafe { libc::close(fd) };
        return Err(std::io::Error::last_os_error());
    }

    // TODO set MTU to

    Ok(unsafe { File::from_raw_fd(fd) })
}

fn main() {
    let _ = env_logger::try_init();

    let args = Cli::parse();
    println!("Args: {args:?}");

    // Init CXL
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    let machine_id = shm_cxl::utils::init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
    let ipc = Arc::new(shm_cxl::core::com::ipc::CXLIpc::init(dev, args.num_hosts));
    let ipc_base = ipc.get_base_cl() as u64;

    // Alloc TUN
    let tun = Arc::new(tun_alloc("cxl").unwrap());
    let mut tun_reader = tun.clone();
    let mut tun_writer = tun.clone();

    //  Host to CXL
    let tx = std::thread::spawn(move || {
        set_machine_id(machine_id);
        let mut ipc = shm_cxl::core::com::ipc::CXLIpc::from_cl_sync(ipc_base as *mut Cacheline).unwrap();
        let mut buf = [0u8; IFF_BUF];

        loop {
            // Get a packet
            let packet_len = tun_reader.read(&mut buf).unwrap();

            // Get the destination IP address
            let (header, _) = Ipv4Header::from_slice(&buf).unwrap();
            let dst = header.destination;

            // Relay the packet
            ipc.try_send_slice_to(dst[3] as u16, &buf[..packet_len]).unwrap();
        }
    });

    // CXL to Host
    let rx = std::thread::spawn(move || {
        set_machine_id(machine_id);
        let mut ipc = shm_cxl::core::com::ipc::CXLIpc::from_cl_sync(ipc_base as *mut Cacheline).unwrap();

        loop {
            match ipc.await_any_slice(None) {
                Ok(packet) => {
                    let payload = packet.1;
                    tun_writer.write_all(payload.as_slice()).unwrap();
                }
                Err(err) => error!("await_any_slice: {err}"),
            }
        }
    });

    tx.join().unwrap();
    rx.join().unwrap();
}
