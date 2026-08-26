mod parser;
mod util;

use std::ops::Add;
use std::time::Duration;

use crate::util::{barrier, is_root, on_fabric_hosts, on_fabric_id, reset, termination_check};
use crate::{
    parser::parse_file,
    util::{all_reduce_max, create_cxl_transport, create_mpi_transport},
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
    // standard fractional-relaxation bound.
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

fn build_initial_stack(items: &[Item], capacity: u64, num_hosts: usize, my_id: usize) -> Vec<Node> {
    assert!(num_hosts > 0);
    let k = (usize::BITS - (num_hosts.max(1) - 1).leading_zeros()) as usize; // ceil(log2(num_hosts)), 0 if num_hosts==1
    assert!(
        k <= items.len(),
        "more hosts ({num_hosts}) than usable partition bits for {} items",
        items.len()
    );
    let num_prefixes = 1usize << k;

    let mut stack = Vec::new();
    for prefix in 0..num_prefixes {
        if prefix % num_hosts != my_id {
            continue;
        } // round-robin ownership, covers every prefix exactly once (extras wrap)

        let mut weight = 0u64;
        let mut profit = 0u64;
        let mut feasible = true;
        for bit in 0..k {
            if (prefix >> bit) & 1 == 1 {
                let item = &items[bit];
                if weight + item.weight > capacity {
                    feasible = false;
                    break;
                } // this prefix is infeasible, skip whole subtree
                weight += item.weight;
                profit += item.profit;
            }
        }
        if !feasible {
            continue;
        }

        let node = Node {
            idx: k,
            weight,
            profit,
            bound: 0,
        };
        let b = bound(&node, items, capacity);
        stack.push(Node { bound: b, ..node });
    }
    stack
}

fn solver(mut items: Vec<Item>, capacity: u64, args: &Cli) -> u64 {
    // Sort by profit/weight ratio
    items.sort_by(|a, b| {
        let ra = a.profit as f64 / a.weight as f64;
        let rb = b.profit as f64 / b.weight as f64;
        rb.partial_cmp(&ra).unwrap()
    });

    let mut reduction_time = Duration::default();

    let mut local_best: u64 = 0;
    let mut stack =
        build_initial_stack(&items, capacity, on_fabric_hosts(), on_fabric_id() as usize);
    let mut reduction_counter: u64 = 0;

    loop {
        let mut steps_this_round: u64 = 0;
        while steps_this_round < args.steps_until_global_reduction {
            steps_this_round += 1;
            let Some(node) = stack.pop() else { break };

            if node.bound <= local_best {
                continue;
            }
            if node.idx == items.len() {
                if node.profit > local_best {
                    local_best = node.profit;
                }
                continue;
            }
            let item = &items[node.idx];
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
            let excl = Node {
                idx: node.idx + 1,
                weight: node.weight,
                profit: node.profit,
                bound: 0,
            };
            let b = bound(&excl, &items, capacity);
            stack.push(Node { bound: b, ..excl });
        }

        // Bound check
        let n = std::time::Instant::now();
        local_best = all_reduce_max(local_best);
        let dur = n.elapsed();
        reduction_time = reduction_time.add(dur);

        //info!("[{}] {local_best}", on_fabric_id());
        reduction_counter += 1;

        // Termination check
        if reduction_counter % args.reductions_until_termination_check == 0 {
            if termination_check(stack.is_empty()) {
                // Needed here to ensure that all CXL hosts correctly reset their state
                barrier();

                // The latency hiding variant could stop on any state that is not a real read
                local_best = all_reduce_max(local_best);
                local_best = all_reduce_max(local_best);
                local_best = all_reduce_max(local_best);

                // nobody has work left, safe to stop together
                break;
            }
        }
    }

    info!(
        "[{}] Reductions: {reduction_counter} in {:?} (steps until reduction {}) Result: {local_best}",
        on_fabric_id(),
        reduction_time,
        args.steps_until_global_reduction,
    );
    local_best
}

#[derive(Default, Clone, Debug, Parser)]
pub struct Cli {
    /// Which Fabric to use
    #[arg(long, default_value = "")]
    pub fabric: String,

    /// Path to input file
    #[arg(long, default_value = "")]
    pub input_file: String,

    #[arg(long, default_value_t = 512)]
    pub steps_until_global_reduction: u64,

    /// How many times a reduction happens until we do a termination check
    #[arg(long, default_value_t = 3)]
    pub reductions_until_termination_check: u64,
}

fn main() {
    let _ = env_logger::try_init();

    let args = Cli::parse();

    match args.fabric.as_str() {
        "MPI" => create_mpi_transport(),
        "CXL" => create_cxl_transport(0),
        "CXLv2" => create_cxl_transport(1),
        _ => {
            info!("Running in local mode")
        }
    }

    if is_root() {
        info!("Args: {args:?}");
    }

    let instances = parse_file(args.input_file.clone()).unwrap();
    for i in instances {
        reset();

        let start = std::time::Instant::now();

        let (capacity, items) = (i.capacity, i.items);

        let local_best = solver(items, capacity, &args);

        let global_best = all_reduce_max(local_best);
        assert!(global_best == i.optimal, "{global_best} != {}", i.optimal);
        if is_root() {
            info!("{} Result: {global_best} in {:?}", i.name, start.elapsed());
        }

        //break;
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
        let mut args = Cli::default();
        let (capacity, items) = load_basic_problem();
        args.steps_until_global_reduction = 1024;
        let local_best = solver(items, capacity, &args);
        let global_best = all_reduce_max(local_best);
        assert!(global_best == 220);
    }
}
