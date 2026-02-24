use shm_core::{flush_range, sfence, ShmRegion};
use std::env;
use std::process;

// ── defaults ────────────────────────────────────────────────────────────────

const DEFAULT_DEV: &str = "/dev/dax0.0";
const DEFAULT_SIZE: usize = 4 * 1024 * 1024 * 1024; // 4 GiB

// ── field table ─────────────────────────────────────────────────────────────
// Derived from the repr(C) layout of AllocatorHeader.
// Each entry: (byte_offset, byte_width, name)
// ShmObj = 2×u64 = 16 bytes.

const FIELDS: &[(usize, usize, &str)] = &[
    (0, 4, "magic"),
    (4, 4, "_pad0"),
    (8, 8, "created"),
    (16, 8, "creation_size_bytes"),
    (24, 8, "used_bytes"),
    (32, 8, "max_bytes"),
    (40, 8, "start_bitvec"),
    (48, 4, "bitvec_pages"),
    (52, 4, "_pad1"),
    (56, 8, "start_mem"),
    (64, 8, "lifetime_allocations"),
    (72, 8, "shm_id_counter"),
    (80, 16, "user_data[0]"),
    (96, 16, "user_data[1]"),
    (112, 16, "user_data[2]"),
    (128, 16, "user_data[3]"),
    (144, 16, "user_data[4]"),
];

// Total header size = end of last field = 144 + 16 = 160 bytes.
const HEADER_SIZE: usize = 160;
const CACHE_LINE: usize = 64;

// ── main ─────────────────────────────────────────────────────────────────────

fn main() {
    let mut args = env::args().skip(1).peekable();

    let mut dev = DEFAULT_DEV.to_string();
    let mut size = DEFAULT_SIZE;

    // Flags can appear before the subcommand.
    while let Some(a) = args.peek() {
        match a.as_str() {
            "--dev" => {
                args.next();
                dev = args.next().unwrap_or_else(|| die("--dev requires a path"));
            }
            "--size" => {
                args.next();
                let s = args
                    .next()
                    .unwrap_or_else(|| die("--size requires a value"));
                size = parse_size(&s);
            }
            _ => break,
        }
    }

    let subcmd = args.next().unwrap_or_else(|| "inspect".to_string());

    match subcmd.as_str() {
        "inspect" => cmd_inspect(&dev, size),
        "erase" => cmd_erase(&dev, size),
        "write" => {
            let off_str = args
                .next()
                .unwrap_or_else(|| die("write: missing <offset>"));
            let val_str = args.next().unwrap_or_else(|| die("write: missing <value>"));
            let offset = parse_u64_auto(&off_str) as usize;
            let value = parse_u64_auto(&val_str);
            cmd_write(&dev, size, offset, value);
        }
        "help" | "--help" | "-h" => print_help(),
        other => {
            eprintln!("unknown command: {other}");
            print_help();
            process::exit(1);
        }
    }
}

// ── commands ─────────────────────────────────────────────────────────────────

/// memcpy header into local buffer, then print field-by-field as raw bytes.
/// No interpretation — offsets and hex only. Works on corrupted headers.
fn cmd_inspect(dev: &str, size: usize) {
    let region = open_region(dev, size);
    let buf = snapshot_header(&region);

    println!("device : {dev}");
    println!(
        "size   : {size} bytes ({:.2} GiB)",
        size as f64 / (1u64 << 30) as f64
    );
    println!("header : {HEADER_SIZE} bytes (local memcpy)");
    println!();
    println!(
        "{:<24} {:>6}  {:>4}  {:<48}  {}",
        "field", "offset", "size", "hex (le)", "decimal (le)"
    );
    println!("{}", "─".repeat(100));

    for &(off, width, name) in FIELDS {
        let end = off + width;
        if end > buf.len() {
            println!("{:<24} {:>6}  {:>4}  (out of range)", name, off, width);
            continue;
        }
        let bytes = &buf[off..end];
        let hex = bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let dec = le_bytes_to_u128(bytes);
        println!(
            "{:<24} {:>6}  {:>4}  {:<48}  {}",
            name, off, width, hex, dec
        );
    }

    println!();
    println!("raw header dump:");
    hex_dump(&buf, 0);
}

/// Zero the entire header block and flush.
fn cmd_erase(dev: &str, size: usize) {
    let mut region = open_region(dev, size);
    let ptr = region
        .ptr_at(0, HEADER_SIZE)
        .unwrap_or_else(|| die("region too small for header"));

    println!("erasing {HEADER_SIZE} bytes at offset 0 on {dev} ...");
    unsafe {
        std::ptr::write_bytes(ptr, 0u8, HEADER_SIZE);
        flush_range(ptr, HEADER_SIZE);
        sfence();
    }
    println!("done.");
}

/// Copy the cache line containing <offset>, patch 8 bytes, write back + flush.
fn cmd_write(dev: &str, size: usize, offset: usize, value: u64) {
    if offset + 8 > size {
        die::<()>(&format!(
            "offset {offset:#x} + 8 exceeds region size {size}"
        ));
    }

    let mut region = open_region(dev, size);

    let cl_base = offset & !(CACHE_LINE - 1);
    let cl_end = cl_base + CACHE_LINE;

    if cl_end > size {
        die::<()>(&format!(
            "cache line [{cl_base:#x}..{cl_end:#x}) exceeds region size"
        ));
    }

    let cl_ptr = region
        .ptr_at(cl_base as u64, CACHE_LINE)
        .unwrap_or_else(|| die("region too small"));

    // Snapshot cache line.
    let mut cl_buf = [0u8; 64];
    unsafe {
        std::ptr::copy_nonoverlapping(cl_ptr, cl_buf.as_mut_ptr(), CACHE_LINE);
    }

    println!("cache line before:");
    hex_dump(&cl_buf, cl_base);

    // Patch.
    let inner = offset - cl_base;
    cl_buf[inner..inner + 8].copy_from_slice(&value.to_le_bytes());

    println!("cache line after (patching offset {offset:#x} = {value:#018x}):");
    hex_dump(&cl_buf, cl_base);

    // Write back + flush.
    unsafe {
        std::ptr::copy_nonoverlapping(cl_buf.as_ptr(), cl_ptr, CACHE_LINE);
        flush_range(cl_ptr, CACHE_LINE);
        sfence();
    }
    println!("done.");
}

// ── helpers ───────────────────────────────────────────────────────────────────

fn open_region(dev: &str, size: usize) -> ShmRegion {
    ShmRegion::open(dev, size).unwrap_or_else(|e| {
        eprintln!("failed to open {dev}: {e}");
        process::exit(1);
    })
}

fn snapshot_header(region: &ShmRegion) -> Vec<u8> {
    let src = region
        .ptr_at(0, HEADER_SIZE)
        .unwrap_or_else(|| die("region smaller than header"));

    let mut buf = vec![0u8; HEADER_SIZE];
    unsafe {
        std::ptr::copy_nonoverlapping(src, buf.as_mut_ptr(), HEADER_SIZE);
    }
    buf
}

fn le_bytes_to_u128(bytes: &[u8]) -> u128 {
    let mut out = 0u128;
    for (i, &b) in bytes.iter().enumerate() {
        out |= (b as u128) << (i * 8);
    }
    out
}

fn hex_dump(buf: &[u8], base_offset: usize) {
    for (i, chunk) in buf.chunks(16).enumerate() {
        let addr = base_offset + i * 16;
        print!("    {addr:08x}:  ");
        for b in chunk {
            print!("{b:02x} ");
        }
        for _ in chunk.len()..16 {
            print!("   ");
        }
        print!(" |");
        for &b in chunk {
            let c = if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            };
            print!("{c}");
        }
        println!("|");
    }
}

fn parse_u64_auto(s: &str) -> u64 {
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).unwrap_or_else(|_| die(&format!("bad hex: {s}")))
    } else if let Some(b) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(b, 2).unwrap_or_else(|_| die(&format!("bad binary: {s}")))
    } else {
        s.parse::<u64>()
            .unwrap_or_else(|_| die(&format!("bad integer: {s}")))
    }
}

fn parse_size(s: &str) -> usize {
    if let Some(n) = s.strip_suffix("GiB").or_else(|| s.strip_suffix("G")) {
        n.parse::<usize>()
            .unwrap_or_else(|_| die(&format!("bad size: {s}")))
            * (1 << 30)
    } else if let Some(n) = s.strip_suffix("MiB").or_else(|| s.strip_suffix("M")) {
        n.parse::<usize>()
            .unwrap_or_else(|_| die(&format!("bad size: {s}")))
            * (1 << 20)
    } else {
        s.parse::<usize>()
            .unwrap_or_else(|_| die(&format!("bad size: {s}")))
    }
}

fn print_help() {
    println!(
        "shm-inspect — inspect / repair CXL shared memory header\n\
         \n\
         USAGE:\n\
             shm-inspect [OPTIONS] [COMMAND]\n\
         \n\
         OPTIONS:\n\
             --dev  <path>          DAX device path  (default: {DEFAULT_DEV})\n\
             --size <bytes|GiB|MiB> Region size      (default: 4GiB)\n\
         \n\
         COMMANDS:\n\
             inspect                Print header fields from local memcpy (default)\n\
             erase                  Zero header block + CLWB+SFENCE\n\
             write <offset> <u64>   Copy cache line, patch 8 bytes, write back + flush\n\
                                    Accepts decimal, 0x hex, 0b binary\n\
         \n\
         EXAMPLES:\n\
             shm-inspect\n\
             shm-inspect --dev /dev/dax1.0 --size 8GiB inspect\n\
             shm-inspect erase\n\
             shm-inspect write 0x00 0xCE110001\n\
             shm-inspect write 0 0\n\
        "
    );
}

fn die<T>(msg: &str) -> T {
    eprintln!("error: {msg}");
    process::exit(1);
}
