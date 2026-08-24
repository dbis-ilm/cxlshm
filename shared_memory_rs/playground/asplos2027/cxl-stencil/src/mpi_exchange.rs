use std::time::{Duration, Instant};

use mpi::datatype::PartitionMut;
use mpi::traits::*;

use crate::stencil_core::{LocalGrid, RowPartition, init_local_grids, update_local_block};

const TAG_UPWARD: i32 = 1;
const TAG_DOWNWARD: i32 = 2;

fn exchange_halos(world: &mpi::topology::SimpleCommunicator, part: &RowPartition, old: &mut LocalGrid) {
   let send_up = part.up_peer.map(|_| old.first_owned_row().to_vec());

    mpi::request::scope(|scope| {
        let recv_req = part.down_peer.map(|peer| {
            world
                .process_at_rank(peer as i32)
                .immediate_receive_into_with_tag(scope, old.bottom_halo_mut(), TAG_UPWARD)
        });
        let send_req = match (part.up_peer, send_up.as_ref()) {
            (Some(peer), Some(row)) => Some(
                world
                    .process_at_rank(peer as i32)
                    .immediate_send_with_tag(scope, &row[..], TAG_UPWARD),
            ),
            _ => None,
        };

        if let Some(req) = recv_req {
            req.wait();
        }
        if let Some(req) = send_req {
            req.wait();
        }
    });

    let send_down = part.down_peer.map(|_| old.last_owned_row().to_vec());

    mpi::request::scope(|scope| {
        let recv_req = part.up_peer.map(|peer| {
            world
                .process_at_rank(peer as i32)
                .immediate_receive_into_with_tag(scope, old.top_halo_mut(), TAG_DOWNWARD)
        });
        let send_req = match (part.down_peer, send_down.as_ref()) {
            (Some(peer), Some(row)) => Some(
                world
                    .process_at_rank(peer as i32)
                    .immediate_send_with_tag(scope, &row[..], TAG_DOWNWARD),
            ),
            _ => None,
        };

        if let Some(req) = recv_req {
            req.wait();
        }
        if let Some(req) = send_req {
            req.wait();
        }
    });
}

fn gather_result(
    world: &mpi::topology::SimpleCommunicator,
    rows: usize,
    cols: usize,
    part: &RowPartition,
    old: &LocalGrid,
) -> Option<Vec<f64>> {
    let rank = world.rank();
    let size = world.size();
    let root = world.process_at_rank(0);
    let sendbuf = old.owned_rows();

    if rank == 0 {
        let mut grid = vec![0.0; rows * cols];
        let counts: Vec<mpi::Count> = (0..size)
            .map(|peer| {
                let peer_part = RowPartition::new(rows, peer as usize, size as usize);
                (peer_part.local_rows * cols) as mpi::Count
            })
            .collect();
        let displs: Vec<mpi::Count> = (0..size)
            .map(|peer| {
                let peer_part = RowPartition::new(rows, peer as usize, size as usize);
                (peer_part.row_begin * cols) as mpi::Count
            })
            .collect();

        let mut partition = PartitionMut::new(&mut grid[..], counts, &displs[..]);
        root.gather_varcount_into_root(sendbuf, &mut partition);
        Some(grid)
    } else {
        let _ = part;
        root.gather_varcount_into(sendbuf);
        None
    }

}


pub fn run_mpi_exchange(
    rows: usize,
    cols: usize,
    steps: usize,
    expected_ranks: u16,
) -> Option<Vec<f64>> {
    run_mpi_exchange_timed(rows, cols, steps, expected_ranks).0
}


pub fn run_mpi_exchange_timed(
    rows: usize,
    cols: usize,
    steps: usize,
    expected_ranks: u16,
) -> (Option<Vec<f64>>, Duration) {
    let universe = mpi::initialize().unwrap();
    let world = universe.world();
    let rank = world.rank();
    let size = world.size();

    assert_eq!(
        size as u16, expected_ranks,
        "mpi-exchange expected {expected_ranks} ranks, got {size}"
    );

    let part = RowPartition::new(rows, rank as usize, size as usize);
    let (mut old, mut new) = init_local_grids(rows, cols, &part);

    world.barrier();
    let t = Instant::now();

    for _ in 0..steps {
        if part.local_rows > 0 {
            exchange_halos(&world, &part, &mut old);
            update_local_block(&old, &mut new);
            std::mem::swap(&mut old, &mut new);
        }

        // Keep the baseline in lockstep to match the current CXL exchange mode.
        world.barrier();
    }

    world.barrier();
    let kernel = t.elapsed();

    (gather_result(&world, rows, cols, &part, &old), kernel)

}
