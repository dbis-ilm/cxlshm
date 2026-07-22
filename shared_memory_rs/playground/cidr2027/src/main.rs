use clap::Parser;
use cidr2027::utils::Cli;

// TODO Ringbuffer <HostID, Payload>
// Benchmark der msg/s zeigt?

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");


}
