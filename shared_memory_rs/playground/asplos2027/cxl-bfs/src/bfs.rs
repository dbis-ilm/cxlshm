use crate::frontier::{FrontierSegment, SharedFrontier};
use crate::primitives::{
    FRONTIER_SEGMENT_U64S, HostSharedLock, ShmSegmentedU64Array, ShmU64Array, UNVISITED,
    alloc_cachelines, alloc_u64_region,
};
use crate::utils::Csr;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id, set_machine_cnt, set_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const MIN_CHUNK: usize = 64;
const MAX_CHUNK: usize = 4096;
const TASKS_PER_WORKER: usize = 4;
const EDGES_PER_THREAD: usize = 32768;

fn round_up8(value: usize) -> usize {
    value.div_ceil(8) * 8
}

/// Shared-frontier BFS for non-coherent CXL 2.0.
///
/// The immutable CSR and distance vector are replicated host-locally. Every
/// level's candidate frontier is published through CXL, then all hosts read the
/// same segments, globally deduplicate them, and update their local distances.
/// This preserves an unpartitioned shared frontier without pretending that a
/// cacheable CXL distance array is coherent across hosts.
pub struct SharedBfs<'a> {
    frontier: SharedFrontier,
    distances: Vec<AtomicU64>,
    csr: &'a Csr,
    frontier_capacity: usize,
    myid: u16,
    nhosts: u16,
}

unsafe impl Send for SharedBfs<'_> {}
unsafe impl Sync for SharedBfs<'_> {}

impl<'a> SharedBfs<'a> {
    pub fn create<A: Allocator>(alloc: &A, csr: &'a Csr, source: u64) -> (Self, Cacheline) {
        let n = csr.row_ptr.len() - 1;
        let nhosts = get_machine_cnt() as usize;
        // Each host locally deduplicates its candidates. In the worst case the
        // same vertex is proposed by every host, so retain one n-sized lane per
        // host. Segmentation keeps each allocator request comfortably small.
        let frontier_capacity = round_up8(n.saturating_mul(nhosts) + nhosts * 8).max(8);

        let ctrl = ShmU64Array::from_cl(alloc_u64_region(alloc, SharedFrontier::ctrl_len(nhosts)));
        let (a, a_offset) = ShmSegmentedU64Array::create_uninit_with(
            alloc,
            frontier_capacity,
            FRONTIER_SEGMENT_U64S,
        );
        let (b, b_offset) = ShmSegmentedU64Array::create_uninit_with(
            alloc,
            frontier_capacity,
            FRONTIER_SEGMENT_U64S,
        );
        let lock_stride = HostSharedLock::required_cachelines(nhosts);
        let claim_base = alloc_cachelines(alloc, lock_stride);
        let claim_lock = Arc::new(HostSharedLock::init_shared(claim_base, nhosts));

        let offsets = Cacheline {
            d: [
                ctrl.offset(),
                0,
                a_offset,
                b_offset,
                frontier_capacity as u64,
                0,
                Cacheline::ptr_to_offset(claim_base),
                0,
            ],
        };

        let frontier = SharedFrontier::new(ctrl, a, b, claim_lock, n, nhosts);
        frontier.seed(source);
        (
            Self {
                frontier,
                distances: (0..n).map(|_| AtomicU64::new(UNVISITED)).collect(),
                csr,
                frontier_capacity,
                myid: get_machine_id(),
                nhosts: get_machine_cnt(),
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline, csr: &'a Csr) -> Self {
        let nhosts = get_machine_cnt() as usize;
        let ctrl = ShmU64Array::from_offset(offsets.d[0]);
        let n = SharedFrontier::n_from_ctrl(&ctrl);
        let claim_lock = Arc::new(HostSharedLock::attach(
            Cacheline::ptr_from_offset(offsets.d[6]),
            nhosts,
        ));
        let frontier = SharedFrontier::new(
            ctrl,
            ShmSegmentedU64Array::attach(offsets.d[2]),
            ShmSegmentedU64Array::attach(offsets.d[3]),
            claim_lock,
            n,
            nhosts,
        );
        Self {
            frontier,
            distances: (0..n).map(|_| AtomicU64::new(UNVISITED)).collect(),
            csr,
            frontier_capacity: offsets.d[4] as usize,
            myid: get_machine_id(),
            nhosts: get_machine_cnt(),
        }
    }

    /// Read and deduplicate the entire shared frontier on every host. Because
    /// every host starts with the same distance vector and consumes the same
    /// ordered segments, their replicated visited state remains identical.
    fn gather_active(&self, level: u64, segments: &[FrontierSegment], total: usize) -> Vec<u64> {
        let current = self.frontier.current(level);
        let mut active = Vec::with_capacity(total);
        {
            let _load_timer = CxlMetricTimer::load();
            self.frontier.invalidate_segments(level, segments);
            for segment in segments {
                for offset in 0..segment.len {
                    active.push(current.load_local(segment.base + offset));
                }
            }
        }
        active.sort_unstable();
        active.dedup();
        active.retain(|&vertex| {
            self.distances[vertex as usize]
                .compare_exchange(UNVISITED, level, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        });
        active
    }

    fn expand_assigned(&self, active: &[u64], chunk: usize, next_chunk: &AtomicUsize) -> Vec<u64> {
        let mut candidates = Vec::new();
        loop {
            // Chunk ownership depends only on host id/count. Threads on this
            // host draw from its sequence, so heterogeneous 48/64-core hosts
            // cannot leave gaps or overlap work.
            let chunk_index = next_chunk.fetch_add(self.nhosts as usize, Ordering::Relaxed);
            let begin = chunk_index.saturating_mul(chunk);
            if begin >= active.len() {
                break;
            }
            let end = (begin + chunk).min(active.len());
            for &node in &active[begin..end] {
                let row_begin = self.csr.row_ptr[node as usize] as usize;
                let row_end = self.csr.row_ptr[node as usize + 1] as usize;
                for &neighbour in &self.csr.col_idx[row_begin..row_end] {
                    if self.distances[neighbour as usize].load(Ordering::Relaxed) == UNVISITED {
                        candidates.push(neighbour);
                    }
                }
            }
        }
        candidates
    }

    pub fn run(&self, requested_threads: usize) {
        barrier_wait_all();

        loop {
            let (level, segments, total) = self.frontier.snapshot();
            if total == 0 {
                break;
            }
            let active = self.gather_active(level, &segments, total);
            let edges: usize = active
                .iter()
                .map(|&node| {
                    (self.csr.row_ptr[node as usize + 1] - self.csr.row_ptr[node as usize]) as usize
                })
                .sum();
            let threads = requested_threads
                .max(1)
                .min(edges / EDGES_PER_THREAD + 1)
                .min(active.len().max(1));
            let chunk = active
                .len()
                .div_ceil((self.nhosts as usize * 16 * TASKS_PER_WORKER).max(1))
                .clamp(MIN_CHUNK, MAX_CHUNK);
            let next_chunk = AtomicUsize::new(self.myid as usize - 1);

            let mut candidates: Vec<u64> = std::thread::scope(|scope| {
                let active = &active;
                let next_chunk = &next_chunk;
                let handles: Vec<_> = (0..threads)
                    .map(|_| {
                        scope.spawn(move || {
                            set_machine_id(self.myid);
                            set_machine_cnt(self.nhosts);
                            self.expand_assigned(active, chunk, next_chunk)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().unwrap())
                    .collect()
            });
            candidates.sort_unstable();
            candidates.dedup();

            let me = (self.myid - 1) as usize;
            if candidates.is_empty() {
                self.frontier.publish_next(level, me, 0, 0);
            } else {
                let padded_len = round_up8(candidates.len());
                let base = self.frontier.reserve_next(padded_len);
                assert!(
                    base + candidates.len() <= self.frontier_capacity,
                    "shared frontier capacity exceeded"
                );
                let next = self.frontier.next(level);
                {
                    let _store_timer = CxlMetricTimer::store();
                    for (offset, &vertex) in candidates.iter().enumerate() {
                        next.store_local(base + offset, vertex);
                    }
                    next.flush_slice(base, candidates.len());
                }
                self.frontier
                    .publish_next(level, me, base, candidates.len());
            }

            barrier_wait_all();
            if self.myid == 1 {
                self.frontier.advance_level(level);
            } else {
                self.frontier.wait_for_level(level + 1);
            }
        }
    }

    pub fn collect_distances(&self) -> Vec<u64> {
        self.distances
            .iter()
            .map(|distance| distance.load(Ordering::Relaxed))
            .collect()
    }
}
