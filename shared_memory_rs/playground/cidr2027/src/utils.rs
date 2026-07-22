use clap::Parser;

/// Search for a pattern in a file and display the lines that contain it.
#[derive(Debug, Parser)]
pub struct Cli {
    /// 0 => baseline, n => CXL with 1 Host
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,
}
