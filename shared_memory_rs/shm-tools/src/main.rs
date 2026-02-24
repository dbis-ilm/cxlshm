use cxl_shm_core::{lfence, ShmOffset, ShmRegion};
use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: shm-inspect <device> <size_bytes>");
        eprintln!("  e.g. shm-inspect /dev/dax0.0 4294967296");
        std::process::exit(1);
    }

    let device = &args[1];
    let len: usize = args[2].parse().expect("size must be a usize");

    let region = ShmRegion::open(device, len).unwrap_or_else(|e| {
        eprintln!("failed to open {device}: {e}");
        std::process::exit(1);
    });

    // Fence before reading — another host may have just written.
    unsafe { lfence() };

    let h = region.header();

    println!(
        "=== ShmRegion: {device} ({len} bytes = {:.2} GiB) ===",
        len as f64 / (1 << 30) as f64
    );

    println!();
    println!(
        "  magic              : {:#010x} {}",
        h.magic,
        if h.is_initialized() {
            "(VALID)"
        } else {
            "(NOT INITIALIZED)"
        }
    );

    if !h.is_initialized() {
        println!("  (no further fields decoded — magic mismatch)");
        return;
    }

    let created = h.created;
    // Format as UTC string without pulling in chrono — just use libc ctime.
    let time_str = unsafe {
        let s = libc::ctime(&created);
        if s.is_null() {
            "unknown".to_string()
        } else {
            std::ffi::CStr::from_ptr(s)
                .to_string_lossy()
                .trim()
                .to_string()
        }
    };

    println!("  created            : {} ({})", h.created, time_str);
    println!(
        "  creation_size      : {} bytes ({:.2} GiB)",
        h.creation_size_bytes,
        h.creation_size_bytes as f64 / (1 << 30) as f64
    );
    println!(
        "  used_bytes         : {} ({:.2}%)",
        h.used_bytes,
        if h.max_bytes > 0 {
            h.used_bytes as f64 / h.max_bytes as f64 * 100.0
        } else {
            0.0
        }
    );
    println!("  max_bytes          : {}", h.max_bytes);
    println!();
    println!("  start_bitvec       : {}", fmt_offset(h.start_bitvec));
    println!("  bitvec_pages       : {}", h.bitvec_pages);
    println!("  start_mem          : {}", fmt_offset(h.start_mem));
    println!();
    println!("  lifetime_allocs    : {}", h.lifetime_allocations);
    println!("  shm_id_counter     : {}", h.shm_id_counter);
    println!();
    println!("  user_data slots:");
    for (i, obj) in h.user_data.iter().enumerate() {
        if obj.is_set() {
            println!(
                "    [{}] offset={} size={} bytes",
                i, obj.offset.0, obj.size_bytes
            );
        } else {
            println!("    [{}] (empty)", i);
        }
    }
    println!();

    // Raw hex dump of first 128 bytes for debugging surprises.
    println!("  raw header hex (first 128 bytes):");
    let raw = unsafe { std::slice::from_raw_parts(h as *const _ as *const u8, 128.min(len)) };
    for (i, chunk) in raw.chunks(16).enumerate() {
        print!("    {:04x}: ", i * 16);
        for b in chunk {
            print!("{:02x} ", b);
        }
        println!();
    }
}

fn fmt_offset(o: ShmOffset) -> String {
    if o.is_null() {
        "NULL".to_string()
    } else {
        format!("{} ({:#x})", o.0, o.0)
    }
}
