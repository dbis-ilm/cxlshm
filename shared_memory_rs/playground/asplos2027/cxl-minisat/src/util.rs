use std::fs::File;
use std::io::Read;
use std::process;
use std::sync::OnceLock;
use std::time::Instant;

#[cfg(not(target_os = "linux"))]
pub fn mem_used_peak() -> i32 {
    -1
}

#[cfg(target_os = "linux")]
pub fn mem_used_peak() -> i32 {
    let mut buf = String::new();
    let mut stats = File::open(&format!("/proc/{}/status", process::id()))
        .expect("Couldn't open /proc/../status");
    stats
        .read_to_string(&mut buf)
        .expect("Couldn't read from /proc/../status");
    let line = buf
        .lines()
        .filter(|line| line.starts_with("VmPeak:"))
        .next()
        .expect("Couldn't find VmPeak in /proc/../status");
    let mem_kb: String = line.chars().filter(|c| c.is_digit(10)).collect();
    let mem_kb: usize = mem_kb.parse().unwrap();

    mem_kb as i32
}

// Start time and id
static REF: OnceLock<(Instant, i32)> = OnceLock::new();

pub fn init_logger(id: i32, start: Instant) {
    REF.set((start, id))
        .expect("init_logger cant only be called once");
}

pub fn log(str: impl ToString) {
    let d = REF.get().unwrap();
    println!("[{}] {:?} {}", d.1, d.0.elapsed(), str.to_string());
}
