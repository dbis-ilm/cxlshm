use crate::frontier::{FrontierSegment, SharedFrontier};
use crate::primitives::{
    HostSharedLock, ShmU64Array, UNVISITED, alloc_cachelines, alloc_u64_region,
};
use crate::utils::Csr;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id, set_machine_cnt, set_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;
use std::sync::Arc;

// Each lock protects distance cachelines whose index has the same residue.
// Candidates are deduplicated and batched by stripe, so a host acquires each
// needed inter-host lock at most once per BFS level.
// Four stripes expose more independent commit paths than the three-host
// machine while keeping Bakery-lock traffic bounded on high-diameter graphs.
const VISIT_STRIPES: usize = 4;
const MIN_CHUNK: usize = 64;
const MAX_CHUNK: usize = 4096;
const TASKS_PER_WORKER: usize = 4;
const EDGES_PER_THREAD: usize = 32768;

fn round_up8(value: usize) -> usize {
    value.div_ceil(8) * 8
}

pub struct SharedBfs<'a> {
    frontier: SharedFrontier,
    visit_locks: Vec<HostSharedLock>,
    dist: ShmU64Array,
    // Every process already loads the same immutable CSR. Keeping topology
    // host-local avoids a ~182 MiB CXL allocation for as-Skitter and removes
    // unnecessary non-coherent reads from the shared-memory hot path.
    csr: &'a Csr,
    n: usize,
    myid: u16,
    nhosts: u16,
}

unsafe impl Send for SharedBfs<'_> {}
unsafe impl Sync for SharedBfs<'_> {}

impl<'a> SharedBfs<'a> {
    pub fn create<A: Allocator>(alloc: &A, csr: &'a Csr, source: u64) -> (Self, Cacheline) {
        let n = csr.row_ptr.len() - 1;
        let nhosts = get_machine_cnt() as usize;
        let frontier_capacity = round_up8(n + nhosts * 8).max(8);

        let ctrl = ShmU64Array::from_cl(alloc_u64_region(alloc, SharedFrontier::ctrl_len(nhosts)));
        let a = ShmU64Array::from_cl(alloc_u64_region(alloc, frontier_capacity));
        let b = ShmU64Array::from_cl(alloc_u64_region(alloc, frontier_capacity));
        let dist = ShmU64Array::from_cl(alloc_u64_region(alloc, n));

        let lock_stride = HostSharedLock::required_cachelines(nhosts);
        let claim_base = alloc_cachelines(alloc, lock_stride);
        let visit_base = alloc_cachelines(alloc, lock_stride * VISIT_STRIPES);
        let claim_lock = Arc::new(HostSharedLock::init_shared(claim_base, nhosts));
        let visit_locks = (0..VISIT_STRIPES)
            .map(|stripe| {
                HostSharedLock::init_shared(unsafe { visit_base.add(stripe * lock_stride) }, nhosts)
            })
            .collect();

        dist.fill_flush(n, UNVISITED);
        dist.set(source as usize, 0);

        let offsets = Cacheline {
            d: [
                ctrl.offset(),
                dist.offset(),
                a.offset(),
                b.offset(),
                0,
                0,
                Cacheline::ptr_to_offset(claim_base),
                Cacheline::ptr_to_offset(visit_base),
            ],
        };

        let frontier = SharedFrontier::new(ctrl, a, b, claim_lock, n, nhosts);
        frontier.seed(source);

        (
            Self {
                frontier,
                visit_locks,
                dist,
                csr,
                n,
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
        let lock_stride = HostSharedLock::required_cachelines(nhosts);
        let visit_base = Cacheline::ptr_from_offset(offsets.d[7]);
        let visit_locks = (0..VISIT_STRIPES)
            .map(|stripe| {
                HostSharedLock::attach(unsafe { visit_base.add(stripe * lock_stride) }, nhosts)
            })
            .collect();

        let frontier = SharedFrontier::new(
            ctrl,
            ShmU64Array::from_offset(offsets.d[2]),
            ShmU64Array::from_offset(offsets.d[3]),
            claim_lock,
            n,
            nhosts,
        );

        Self {
            frontier,
            visit_locks,
            dist: ShmU64Array::from_offset(offsets.d[1]),
            csr,
            n,
            myid: get_machine_id(),
            nhosts: get_machine_cnt(),
        }
    }

    fn expand_claimed(
        &self,
        level: u64,
        segments: &[FrontierSegment],
        total: usize,
        chunk: usize,
    ) -> Vec<u64> {
        let current = self.frontier.current(level);
        let mut candidates = Vec::new();

        while let Some((logical_begin, logical_end)) = self.frontier.claim_chunk(total, chunk) {
            let _load_timer = CxlMetricTimer::load();
            let mut segment_logical_begin = 0usize;
            for segment in segments {
                let segment_logical_end = segment_logical_begin + segment.len;
                let begin = logical_begin.max(segment_logical_begin);
                let end = logical_end.min(segment_logical_end);
                if begin < end {
                    let physical = segment.base + begin - segment_logical_begin;
                    for offset in 0..end - begin {
                        let node = current.load_local(physical + offset) as usize;
                        let row_begin = self.csr.row_ptr[node] as usize;
                        let row_end = self.csr.row_ptr[node + 1] as usize;
                        for edge in row_begin..row_end {
                            let neighbour = self.csr.col_idx[edge];
                            candidates.push(neighbour);
                        }
                    }
                }
                if segment_logical_end >= logical_end {
                    break;
                }
                segment_logical_begin = segment_logical_end;
            }
        }
        candidates
    }

    /// Globally claim locally deduplicated candidates. Locks are striped by
    /// distance cacheline, preserving correctness without assigning vertices
    /// or graph partitions to particular hosts.
    fn claim_candidates(&self, candidates: Vec<u64>, level: u64) -> Vec<u64> {
        let mut buckets = vec![Vec::<u64>::new(); VISIT_STRIPES];
        for vertex in candidates {
            buckets[(vertex as usize / 8) % VISIT_STRIPES].push(vertex);
        }

        let me = (self.myid - 1) as usize;
        let mut accepted = Vec::new();
        for step in 0..VISIT_STRIPES {
            let stripe = (step + me) % VISIT_STRIPES;
            let bucket = &buckets[stripe];
            if bucket.is_empty() {
                continue;
            }
            let _guard = self.visit_locks[stripe].lock();
            let mut cursor = 0usize;
            while cursor < bucket.len() {
                let cacheline = bucket[cursor] as usize / 8;
                let mut end = cursor + 1;
                while end < bucket.len() && bucket[end] as usize / 8 == cacheline {
                    end += 1;
                }
                let first = cacheline * 8;
                let span = (self.n - first).min(8);
                self.dist.invalidate_slice(first, span);
                let mut changed = false;
                for &vertex in &bucket[cursor..end] {
                    let index = vertex as usize;
                    if self.dist.load_local(index) == UNVISITED {
                        self.dist.store_local(index, level + 1);
                        accepted.push(vertex);
                        changed = true;
                    }
                }
                if changed {
                    self.dist.flush_slice(first, span);
                }
                cursor = end;
            }
        }
        accepted
    }

    pub fn run(&self, requested_threads: usize) {
        let edges = self.csr.col_idx.len();
        barrier_wait_all();

        loop {
            let (level, segments, total) = self.frontier.snapshot();
            if total == 0 {
                break;
            }
            self.frontier.invalidate_segments(level, &segments);

            let average_degree = edges.div_ceil(self.n.max(1)).max(1);
            let estimated_edges = total.saturating_mul(average_degree);
            let threads = requested_threads
                .max(1)
                .min((estimated_edges / EDGES_PER_THREAD + 1).max(1))
                .min(total.max(1));
            let desired_tasks = self.nhosts as usize * threads * TASKS_PER_WORKER;
            let chunk = total
                .div_ceil(desired_tasks.max(1))
                .clamp(MIN_CHUNK, MAX_CHUNK);

            let mut candidates: Vec<u64> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..threads)
                    .map(|_| {
                        scope.spawn(|| {
                            set_machine_id(self.myid);
                            set_machine_cnt(self.nhosts);
                            self.expand_claimed(level, &segments, total, chunk)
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
            let accepted = self.claim_candidates(candidates, level);

            let me = (self.myid - 1) as usize;
            if accepted.is_empty() {
                self.frontier.publish_next(level, me, 0, 0);
            } else {
                let padded_len = round_up8(accepted.len());
                let base = self.frontier.reserve_next(padded_len);
                assert!(base + accepted.len() <= self.n + self.nhosts as usize * 8);
                let next = self.frontier.next(level);
                for (offset, &vertex) in accepted.iter().enumerate() {
                    next.store_local(base + offset, vertex);
                }
                next.flush_slice(base, accepted.len());
                self.frontier.publish_next(level, me, base, accepted.len());
            }

            barrier_wait_all();
            if self.myid == 1 {
                self.frontier.advance_level(level);
            }
            barrier_wait_all();
        }
    }

    pub fn collect_distances(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        self.dist.invalidate_range(self.n);
        (0..self.n)
            .map(|index| self.dist.load_local(index))
            .collect()
    }
}
