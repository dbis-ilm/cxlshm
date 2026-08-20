use std::sync::Mutex;
use std::time::Instant;

// Global storage
static TIMESTAMPS: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

/// Creates a new timestamp with the given tag and appends it to the global vector.
pub fn create_timestamp(tag: &str) {
    let mut timestamps = TIMESTAMPS.lock().unwrap();
    timestamps.push((tag.to_string(), Instant::now()));
}

/// Returns a clone of the entire timestamp vector for custom processing.
pub fn get_timestamps() -> Vec<(String, Instant)> {
    let timestamps = TIMESTAMPS.lock().unwrap();
    timestamps.clone()
}

/// Prints all timestamps in order with their deltas to the previous timestamp.
pub fn print_timestamps() {
    let timestamps = TIMESTAMPS.lock().unwrap();

    if timestamps.is_empty() {
        println!("No timestamps recorded.");
        return;
    }

    println!("{}", "=".repeat(56));
    println!("{:<30} {:>12} {:>12}", "tag","elapsed","delta");
    println!("{}", "-".repeat(56));

    let mut prev = timestamps[0].1;
    for (i, (tag, ts)) in timestamps.iter().enumerate() {
        if i == 0 {
            println!("{:<30} {:>12.7} {:>12.7}", tag, ts.duration_since(timestamps[0].1).as_secs_f64(), 0.0);
        } else {
            let delta = ts.duration_since(prev).as_secs_f64();
            println!("{:<30} {:>12.7} {:>12.7}", tag, ts.duration_since(timestamps[0].1).as_secs_f64(),delta);
        }
        prev = *ts;
    }
    println!("{}", "=".repeat(56));
}

/// Clears all recorded timestamps.
pub fn clear_timestamps() {
    let mut timestamps = TIMESTAMPS.lock().unwrap();
    timestamps.clear();
}

