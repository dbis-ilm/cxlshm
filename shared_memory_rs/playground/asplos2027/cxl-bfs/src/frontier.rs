use crate::primitives::{HostSharedLock, ShmSegmentedU64Array, ShmU64Array};
use shm_cxl::utils::timestamps::SpinCounter;
use std::sync::Arc;

const LEVEL: usize = 0;
const CURSOR: usize = 1;
const NEXT_ALLOC: usize = 2;
const N_IDX: usize = 3;
const META_BASE: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct FrontierSegment {
    pub base: usize,
    pub len: usize,
}

/// Double-buffered shared frontier. Each host publishes one aligned segment;
/// workers deterministically divide the combined frontier without touching a
/// shared cursor. Segment metadata prevents hosts from writing the same
/// non-coherent cacheline.
pub struct SharedFrontier {
    ctrl: ShmU64Array,
    buffers: [ShmSegmentedU64Array; 2],
    claim_lock: Arc<HostSharedLock>,
    n: usize,
    nhosts: usize,
}

unsafe impl Send for SharedFrontier {}
unsafe impl Sync for SharedFrontier {}

impl SharedFrontier {
    pub fn ctrl_len(nhosts: usize) -> usize {
        META_BASE + 2 * nhosts * 8
    }

    pub fn new(
        ctrl: ShmU64Array,
        a: ShmSegmentedU64Array,
        b: ShmSegmentedU64Array,
        claim_lock: Arc<HostSharedLock>,
        n: usize,
        nhosts: usize,
    ) -> Self {
        Self {
            ctrl,
            buffers: [a, b],
            claim_lock,
            n,
            nhosts,
        }
    }

    fn meta_index(&self, parity: usize, host: usize) -> usize {
        META_BASE + (parity * self.nhosts + host) * 8
    }

    pub fn seed(&self, source: u64) {
        self.buffers[0].store_local(0, source);
        self.buffers[0].flush_slice(0, 1);
        self.ctrl.fill_flush(Self::ctrl_len(self.nhosts), 0);
        self.ctrl.set(N_IDX, self.n as u64);
        let idx = self.meta_index(0, 0);
        self.ctrl.set(idx, 0);
        self.ctrl.set(idx + 1, 1);
    }

    pub fn n_from_ctrl(ctrl: &ShmU64Array) -> usize {
        ctrl.get(N_IDX) as usize
    }

    /// Snapshot the current host-published segments after a level barrier.
    pub fn snapshot(&self) -> (u64, Vec<FrontierSegment>, usize) {
        self.ctrl.invalidate_range(Self::ctrl_len(self.nhosts));
        let level = self.ctrl.load_local(LEVEL);
        let parity = level as usize & 1;
        let mut total = 0usize;
        let mut segments = Vec::with_capacity(self.nhosts);
        for host in 0..self.nhosts {
            let idx = self.meta_index(parity, host);
            let segment = FrontierSegment {
                base: self.ctrl.load_local(idx) as usize,
                len: self.ctrl.load_local(idx + 1) as usize,
            };
            total += segment.len;
            segments.push(segment);
        }
        (level, segments, total)
    }

    pub fn current(&self, level: u64) -> &ShmSegmentedU64Array {
        &self.buffers[level as usize & 1]
    }

    pub fn next(&self, level: u64) -> &ShmSegmentedU64Array {
        &self.buffers[1 - (level as usize & 1)]
    }

    pub fn invalidate_segments(&self, level: u64, segments: &[FrontierSegment]) {
        let current = self.current(level);
        for segment in segments {
            current.invalidate_slice(segment.base, segment.len);
        }
    }

    /// Claim a logical range in the concatenation of all current segments.
    pub fn claim_chunk(&self, total: usize, chunk: usize) -> Option<(usize, usize)> {
        let _guard = self.claim_lock.lock();
        let cursor = self.ctrl.get(CURSOR) as usize;
        if cursor >= total {
            return None;
        }
        let end = (cursor + chunk).min(total);
        self.ctrl.set(CURSOR, end as u64);
        Some((cursor, end))
    }

    /// Reserve one cacheline-aligned range for this host's next frontier.
    pub fn reserve_next(&self, padded_len: usize) -> usize {
        let _guard = self.claim_lock.lock();
        let base = self.ctrl.get(NEXT_ALLOC) as usize;
        self.ctrl.set(NEXT_ALLOC, (base + padded_len) as u64);
        base
    }

    pub fn publish_next(&self, level: u64, host: usize, base: usize, len: usize) {
        let parity = 1 - (level as usize & 1);
        let idx = self.meta_index(parity, host);
        // This cacheline is written only by `host` and read after the barrier.
        self.ctrl.set(idx, base as u64);
        self.ctrl.set(idx + 1, len as u64);
    }

    /// Called by host 1 after every host has published its next segment.
    pub fn advance_level(&self, level: u64) {
        // Reading LEVEL invalidates the control cacheline before updating its
        // three fields, preventing a stale writeback on non-coherent CXL 2.0.
        let observed = self.ctrl.get(LEVEL);
        debug_assert_eq!(observed, level);
        self.ctrl.set(CURSOR, 0);
        self.ctrl.set(NEXT_ALLOC, 0);
        self.ctrl.set(LEVEL, level + 1);
    }

    /// Wait for host 1 to publish the next level after the publish barrier.
    /// A second reusable barrier is unnecessary here: the first barrier has
    /// already made every host's segment visible, and LEVEL is the epoch that
    /// releases readers onto that immutable snapshot.
    pub fn wait_for_level(&self, expected: u64) {
        let mut spins = SpinCounter::new();
        while self.ctrl.get(LEVEL) != expected {
            spins.wait();
        }
    }
}
