mod parser;
mod util;

use crate::util::{barrier, is_root};
use crate::{
    parser::parse_file,
    util::{all_reduce, create_cxl_transport, create_mpi_transport},
};
use clap::Parser;
use log::info;

#[derive(Debug, Clone)]
pub struct Item {
    pub id: u64,
    pub profit: u64,
    pub weight: u64,
    pub in_optimal: bool,
}

struct Node {
    idx: usize, // next item to decide
    weight: u64,
    profit: u64,
    bound: u64, // LP-relaxation upper bound (fractional greedy)
}

fn bound(node: &Node, items: &[Item], capacity: u64) -> u64 {
    // standard fractional-relaxation bound: sort items by value/weight beforehand,
    // greedily fill remaining capacity, allow fractional last item
    let mut w = node.weight;
    let mut b = node.profit as f64;
    for i in node.idx..items.len() {
        if w + items[i].weight <= capacity {
            w += items[i].weight;
            b += items[i].profit as f64;
        } else {
            let remain = capacity - w;
            b += remain as f64 * (items[i].profit as f64 / items[i].weight as f64);
            break;
        }
    }
    b as u64
}

fn solver(mut items: Vec<Item>, capacity: u64, args: &Cli) -> u64 {
    // Sort by profit/weight ratio
    items.sort_by(|a, b| {
        let ra = a.profit as f64 / a.weight as f64;
        let rb = b.profit as f64 / b.weight as f64;
        rb.partial_cmp(&ra).unwrap()
    });

    let mut local_best: u64 = 0;
    let mut stack = vec![Node {
        idx: 0,
        weight: 0,
        profit: 0,
        bound: u64::MAX,
    }];

    // diversify: split initial branch order or seed differently per rank
    // simplest: rank 0 does best-first (sorted stack), others do plain DFS — cheap diversification
    let mut check_counter: u64 = 0;
    let mut reduction_counter: u64 = 0;

    while let Some(node) = stack.pop() {
        check_counter += 1;
        if check_counter % args.steps_until_global_reduce == 0 {
            let global_best = all_reduce(local_best);
            local_best = global_best;
            reduction_counter += 1;
        }

        if node.bound <= local_best {
            continue;
        } // prune
        if node.idx == items.len() {
            if node.profit > local_best {
                local_best = node.profit;
            }
            continue;
        }

        let item = &items[node.idx];

        // branch: include
        if node.weight + item.weight <= capacity {
            let incl = Node {
                idx: node.idx + 1,
                weight: node.weight + item.weight,
                profit: node.profit + item.profit,
                bound: 0,
            };
            let b = bound(&incl, &items, capacity);
            stack.push(Node { bound: b, ..incl });
        }
        // branch: exclude
        let excl = Node {
            idx: node.idx + 1,
            weight: node.weight,
            profit: node.profit,
            bound: 0,
        };
        let b = bound(&excl, &items, capacity);
        stack.push(Node { bound: b, ..excl });
    }

    info!(
        "Reductions: {reduction_counter} (steps until reduction {})",
        args.steps_until_global_reduce
    );
    local_best
}

#[derive(Default, Clone, Debug, Parser)]
pub struct Cli {
    /// How many CXL Hosts to expect
    #[arg(short, long, default_value_t = 3)]
    pub num_hosts: usize,

    /// Which Fabric to use
    #[arg(long, default_value = "")]
    pub fabric: String,

    /// Path to input file
    #[arg(long)]
    pub input_file: String,

    #[arg(short, long, default_value_t = 1024)]
    pub steps_until_global_reduce: u64,
}

fn main() {
    let _ = env_logger::try_init();

    let args = Cli::parse();

    match args.fabric.as_str() {
        "MPI" => create_mpi_transport(),
        "CXL" => create_cxl_transport(&args, 0),
        "CXLv2" => create_cxl_transport(&args, 1),
        _ => {
            info!("Running in local mode")
        }
    }

    if is_root() {
        info!("Args: {args:?}");
    }

    let instances = parse_file(args.input_file.clone()).unwrap();
    for i in instances {
        if i.name != "knapPI_11_50_1000_23" {
            continue;
        }

        let start = std::time::Instant::now();

        let (capacity, items) = (i.capacity, i.items);

        let local_best = solver(items, capacity, &args);

        let global_best = all_reduce(local_best);

        barrier();

        assert!(global_best == i.optimal);
        if is_root() {
            info!("{} Result: {global_best} in {:?}", i.name, start.elapsed());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn load_basic_problem() -> (u64, Vec<Item>) {
        (
            50,
            vec![
                Item {
                    id: 0,
                    weight: 10,
                    profit: 60,
                    in_optimal: false,
                },
                Item {
                    id: 1,
                    weight: 20,
                    profit: 100,
                    in_optimal: true,
                },
                Item {
                    id: 2,
                    weight: 30,
                    profit: 120,
                    in_optimal: true,
                },
            ],
        )
    }

    #[test]
    fn base() {
        let (capacity, items) = load_basic_problem();
        let mut args = Cli::default();
        args.steps_until_global_reduce = 1024;
        let local_best = solver(items, capacity, &args);
        let global_best = all_reduce(local_best);
        assert!(global_best == 220);
    }
}
