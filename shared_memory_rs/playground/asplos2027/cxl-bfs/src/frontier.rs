use crate::primitives::{HostSharedLock, ShmU64Array, UNVISITED};
use std::sync::Arc;

const CUR_LEN: usize = 0;
const NEXT_LEN: usize = 1;
const CURSOR: usize = 2;
const LEVEL: usize = 3;
const N_IDX: usize = 4;

// A shared frontier in CXL shared memory.
// for BFS, SSSP, label propagation
// serialized by lock.
pub struct SharedFrontier {
    ctrl: ShmU64Array,
    a: ShmU64Array,
    b: ShmU64Array,
    lock: Arc<HostSharedLock>,
}

unsafe impl Send for SharedFrontier {}
unsafe impl Sync for SharedFrontier {}

impl SharedFrontier {
    pub fn new(
        ctrl: ShmU64Array,
        a: ShmU64Array,
        b: ShmU64Array,
        lock: Arc<HostSharedLock>,
    ) -> Self {
        SharedFrontier { ctrl, a, b, lock }
    }

    pub fn seed(&self, seeds: &[u64], n: usize) {
        for (i, v) in seeds.iter().enumerate() {
            self.a.store_local(i, *v);
        }
        self.a.flush_range(seeds.len().max(1));
        self.ctrl.set(CUR_LEN, seeds.len() as u64);
        self.ctrl.set(NEXT_LEN, 0);
        self.ctrl.set(CURSOR, 0);
        self.ctrl.set(LEVEL, 0);
        self.ctrl.set(N_IDX, n as u64);
    }

    pub fn n(&self) -> usize {
        self.ctrl.get(N_IDX) as usize
    }

    pub fn level(&self) -> u64 {
        self.ctrl.get(LEVEL)
    }

    pub fn cur_len(&self) -> u64 {
        self.ctrl.get(CUR_LEN)
    }

    pub fn next_len(&self) -> u64 {
        self.ctrl.get(NEXT_LEN)
    }

    fn is_a_current(&self) -> bool {
        self.ctrl.get(LEVEL) % 2 == 0
    }

    pub fn current(&self) -> &ShmU64Array {
        if self.is_a_current() { &self.a } else { &self.b }
    }

    pub fn next(&self) -> &ShmU64Array {
        if self.is_a_current() { &self.b } else { &self.a }
    }

    pub fn claim_chunk(&self, chunk: usize) -> Option<(usize, usize)> {
        let _g = self.lock.lock();
        let cur_len = self.ctrl.get(CUR_LEN);
        let cursor = self.ctrl.get(CURSOR);
        if cursor >= cur_len {
            return None;
        }
        let end = (cursor + chunk as u64).min(cur_len);
        self.ctrl.set(CURSOR, end);
        Some((cursor as usize, end as usize))
    }

    pub fn reserve_next(&self, count: usize) -> usize {
        let _g = self.lock.lock();
        let base = self.ctrl.get(NEXT_LEN);
        self.ctrl.set(NEXT_LEN, base + count as u64);
        base as usize
    }

    pub fn commit_next(&self, candidates: &[u64], level: u64, dist: &ShmU64Array) -> usize {
        if candidates.is_empty() {
            return 0;
        }
        let _g = self.lock.lock();
        let next = self.next();
        let mut ni = self.ctrl.get(NEXT_LEN);
        let mut added = 0usize;
        for &nb in candidates {
            if dist.get(nb as usize) == UNVISITED {
                dist.set(nb as usize, level + 1);
                // RMW: hosts append to interleaved slots that may share a cacheline.
                next.set_rmw(ni as usize, nb);
                ni += 1;
                added += 1;
            }
        }
        self.ctrl.set(NEXT_LEN, ni);
        added
    }

    /// Executed by a single coordinating host between the two per-level barriers.
    pub fn advance_level(&self) {
        let produced = self.ctrl.get(NEXT_LEN);
        let level = self.ctrl.get(LEVEL);
        self.ctrl.set(CUR_LEN, produced);
        self.ctrl.set(NEXT_LEN, 0);
        self.ctrl.set(CURSOR, 0);
        self.ctrl.set(LEVEL, level + 1);
    }
}
