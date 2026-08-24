use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::{
    Cacheline, load_and_store_fence, range_flush, range_flush_sync, range_invalidate,
    range_invalidate_sync, store_fence, stream_copy_u64,
};
use std::alloc::Layout;

pub fn alloc_cachelines<A: Allocator>(alloc: &A, cls: usize) -> *mut Cacheline {
    let mem = alloc
        .allocate(Layout::from_size_align(cls.max(1) * 64, 64).unwrap())
        .unwrap();
    mem.as_ptr() as *mut Cacheline
}

pub fn alloc_u64_region<A: Allocator>(alloc: &A, len_u64: usize) -> *mut Cacheline {
    alloc_cachelines(alloc, len_u64.div_ceil(8).max(1))
}

// The bitmap allocator tracks 64 of its 2 MiB blocks per bitmap word. Using
// one complete word per segment avoids the allocator's cross-word path while
// remaining exactly within its 128 MiB single-allocation limit.
const SEGMENT_U64S: usize = 16 * 1024 * 1024;

/// A u64 view over a CXL region. Callers divide writes into cacheline-aligned,
/// host-owned ranges and explicitly flush/invalidate at synchronization points.
pub struct ShmU64Array {
    base: *mut u64,
}

unsafe impl Send for ShmU64Array {}
unsafe impl Sync for ShmU64Array {}

impl ShmU64Array {
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        ShmU64Array {
            base: base_cl as *mut u64,
        }
    }

    pub fn from_offset(offset: u64) -> Self {
        ShmU64Array::from_cl(Cacheline::ptr_from_offset(offset))
    }

    pub fn offset(&self) -> u64 {
        Cacheline::ptr_to_offset(self.base as *mut Cacheline)
    }

    #[inline]
    pub fn load_local(&self, i: usize) -> u64 {
        unsafe { *self.base.add(i) }
    }

    #[inline]
    pub fn store_local(&self, i: usize, v: u64) {
        unsafe { *self.base.add(i) = v }
    }

    #[inline]
    pub fn ptr_at(&self, i: usize) -> *mut u64 {
        unsafe { self.base.add(i) }
    }

    pub fn invalidate_range(&self, len: usize) {
        range_invalidate_sync(self.base as *const Cacheline, len.div_ceil(8));
    }

    #[inline]
    fn cacheline_span(start: usize, len: usize) -> (usize, usize) {
        if len == 0 {
            return (0, 0);
        }
        let first = start / 8;
        let last = (start + len - 1) / 8;
        (first, last - first + 1)
    }

    /// Flush only the cachelines covering `[start, start+len)`.
    pub fn flush_slice(&self, start: usize, len: usize) {
        let (first, cls) = Self::cacheline_span(start, len);
        if cls == 0 {
            return;
        }
        range_flush_sync(unsafe { (self.base as *const Cacheline).add(first) }, cls);
    }

    /// Invalidate only the cachelines covering `[start, start+len)`.
    pub fn invalidate_slice(&self, start: usize, len: usize) {
        let (first, cls) = Self::cacheline_span(start, len);
        if cls == 0 {
            return;
        }
        range_invalidate_sync(unsafe { (self.base as *const Cacheline).add(first) }, cls);
    }
}

/// A logical u64 array split into allocator-safe CXL allocations.
///
/// The segment length is a power of two so that element addressing needs a
/// shift and a mask rather than a 64-bit division. Bulk phases avoid the
/// per-element path entirely by copying whole [`contiguous_pieces`] ranges.
///
/// [`contiguous_pieces`]: ShmSegmentedU64Array::contiguous_pieces
pub struct ShmSegmentedU64Array {
    segments: Vec<ShmU64Array>,
    len: usize,
    segment_len: usize,
    segment_shift: u32,
}

unsafe impl Send for ShmSegmentedU64Array {}
unsafe impl Sync for ShmSegmentedU64Array {}

impl ShmSegmentedU64Array {
    /// Allocate an uninitialised logical array. The returned offset identifies
    /// the shared segment table that attaching hosts use.
    pub fn create<A: Allocator>(alloc: &A, len: usize) -> (Self, u64) {
        let segment_count = len.max(1).div_ceil(SEGMENT_U64S);
        let table = ShmU64Array::from_cl(alloc_u64_region(alloc, 3 + segment_count));
        let mut segments = Vec::with_capacity(segment_count);
        for segment_index in 0..segment_count {
            let begin = segment_index * SEGMENT_U64S;
            let segment_len = (len.saturating_sub(begin)).min(SEGMENT_U64S).max(1);
            let segment = ShmU64Array::from_cl(alloc_u64_region(alloc, segment_len));
            table.store_local(3 + segment_index, segment.offset());
            segments.push(segment);
        }
        table.store_local(0, len as u64);
        table.store_local(1, SEGMENT_U64S as u64);
        table.store_local(2, segment_count as u64);
        table.flush_slice(0, 3 + segment_count);
        let table_offset = table.offset();
        (
            Self {
                segments,
                len,
                segment_len: SEGMENT_U64S,
                segment_shift: SEGMENT_U64S.trailing_zeros(),
            },
            table_offset,
        )
    }

    pub fn attach(table_offset: u64) -> Self {
        let table = ShmU64Array::from_offset(table_offset);
        table.invalidate_range(3);
        let len = table.load_local(0) as usize;
        let segment_len = table.load_local(1) as usize;
        let segment_count = table.load_local(2) as usize;
        table.invalidate_range(3 + segment_count);
        let segments = (0..segment_count)
            .map(|index| ShmU64Array::from_offset(table.load_local(3 + index)))
            .collect();
        assert!(
            segment_len.is_power_of_two(),
            "segment length must be a power of two"
        );
        Self {
            segments,
            len,
            segment_len,
            segment_shift: segment_len.trailing_zeros(),
        }
    }

    #[inline]
    pub fn load_local(&self, index: usize) -> u64 {
        debug_assert!(index < self.len);
        self.segments[index >> self.segment_shift].load_local(index & (self.segment_len - 1))
    }

    #[inline]
    pub fn store_local(&self, index: usize, value: u64) {
        debug_assert!(index < self.len);
        self.segments[index >> self.segment_shift]
            .store_local(index & (self.segment_len - 1), value);
    }

    /// Split `[start, start+len)` into the maximal ranges that are contiguous
    /// in one CXL allocation, yielding a base pointer and element count each.
    /// Bulk copy and cache-maintenance phases iterate these instead of
    /// resolving a segment per element.
    pub fn contiguous_pieces(
        &self,
        start: usize,
        len: usize,
    ) -> impl Iterator<Item = (*mut u64, usize)> + '_ {
        debug_assert!(start.saturating_add(len) <= self.len);
        let mut cursor = start;
        let end = start + len;
        std::iter::from_fn(move || {
            if cursor >= end {
                return None;
            }
            let segment_index = cursor >> self.segment_shift;
            let segment_offset = cursor & (self.segment_len - 1);
            let chunk = (end - cursor).min(self.segment_len - segment_offset);
            cursor += chunk;
            Some((self.segments[segment_index].ptr_at(segment_offset), chunk))
        })
    }

    pub fn flush_slice(&self, mut start: usize, mut len: usize) {
        debug_assert!(start.saturating_add(len) <= self.len);
        while len != 0 {
            let segment_index = start >> self.segment_shift;
            let segment_offset = start & (self.segment_len - 1);
            let chunk = len.min(self.segment_len - segment_offset);
            self.segments[segment_index].flush_slice(segment_offset, chunk);
            start += chunk;
            len -= chunk;
        }
    }

    pub fn invalidate_slice(&self, mut start: usize, mut len: usize) {
        debug_assert!(start.saturating_add(len) <= self.len);
        while len != 0 {
            let segment_index = start >> self.segment_shift;
            let segment_offset = start & (self.segment_len - 1);
            let chunk = len.min(self.segment_len - segment_offset);
            self.segments[segment_index].invalidate_slice(segment_offset, chunk);
            start += chunk;
            len -= chunk;
        }
    }
}

/// One contiguous move between a host-local buffer and the shared array.
#[derive(Clone, Copy, Debug)]
pub struct Transfer {
    pub shared_begin: usize,
    pub local_begin: usize,
    pub len: usize,
}

/// Chunk size for one unit of copy work. Large enough that the per-chunk fence
/// and dispatch cost disappear, small enough that unequal bucket sizes still
/// balance across the workers.
const TRANSFER_CHUNK_U64S: usize = 1 << 19;

struct SharedSlicePtr(*mut u64);

unsafe impl Send for SharedSlicePtr {}
unsafe impl Sync for SharedSlicePtr {}

fn split_transfers(transfers: &[Transfer]) -> Vec<Transfer> {
    let mut chunks = Vec::new();
    for transfer in transfers {
        let mut done = 0usize;
        while done < transfer.len {
            let len = (transfer.len - done).min(TRANSFER_CHUNK_U64S);
            chunks.push(Transfer {
                shared_begin: transfer.shared_begin + done,
                local_begin: transfer.local_begin + done,
                len,
            });
            done += len;
        }
    }
    chunks
}

fn run_chunks<F>(chunks: Vec<Transfer>, threads: usize, apply: F)
where
    F: Fn(&Transfer) + Sync,
{
    if chunks.is_empty() {
        return;
    }
    let workers = threads.max(1).min(chunks.len());
    if workers == 1 {
        chunks.iter().for_each(&apply);
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (chunks, next, apply) = (&chunks, &next, &apply);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    match chunks.get(index) {
                        Some(chunk) => apply(chunk),
                        None => break,
                    }
                }
            });
        }
    });
}

/// Copy host-local ranges of `src` into the shared array with non-temporal
/// stores, in parallel.
///
/// Every `shared_begin` should be cacheline aligned so that concurrent writers
/// never share a line, which non-coherent CXL 2.0 cannot arbitrate.
pub fn publish_transfers(
    array: &ShmSegmentedU64Array,
    src: &[u64],
    transfers: &[Transfer],
    threads: usize,
) {
    run_chunks(split_transfers(transfers), threads, |chunk| {
        let mut local = chunk.local_begin;
        for (pointer, len) in array.contiguous_pieces(chunk.shared_begin, chunk.len) {
            unsafe { stream_copy_u64(pointer, src[local..].as_ptr(), len) };
            // Non-temporal stores that hit a line still cached from an earlier
            // phase update that line instead of memory, so write it back.
            range_flush(
                pointer as *const Cacheline,
                cacheline_span_len(pointer, len),
            );
            local += len;
        }
        store_fence();
    });
}

/// Copy shared ranges into host-local `dst`, in parallel, dropping any locally
/// cached copy of the source lines first.
pub fn fetch_transfers(
    array: &ShmSegmentedU64Array,
    dst: &mut [u64],
    transfers: &[Transfer],
    threads: usize,
) {
    let dst = SharedSlicePtr(dst.as_mut_ptr());
    let dst = &dst;
    run_chunks(split_transfers(transfers), threads, move |chunk| {
        let mut local = chunk.local_begin;
        for (pointer, len) in array.contiguous_pieces(chunk.shared_begin, chunk.len) {
            range_invalidate(
                pointer as *const Cacheline,
                cacheline_span_len(pointer, len),
            );
            // `clflushopt` is weakly ordered against the loads that follow it.
            load_and_store_fence();
            unsafe { std::ptr::copy_nonoverlapping(pointer, dst.0.add(local), len) };
            local += len;
        }
    });
}

/// Number of cachelines touched by `len` u64 values starting at `pointer`.
#[inline]
fn cacheline_span_len(pointer: *mut u64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let first = pointer as usize / 64;
    let last = (pointer as usize + (len - 1) * 8) / 64;
    last - first + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use shm_cxl::allocator_api2::alloc::Global;
    use shm_cxl::core::set_global_offset;

    /// Shared offsets are byte offsets from the mapped CXL base. Heap-backed
    /// test arrays use a zero base, which makes them their own address space.
    fn init_offsets() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| set_global_offset(0));
    }

    fn round_up_to_cacheline(value: usize) -> usize {
        value.div_ceil(8) * 8
    }

    /// Exercises chunk splitting, segment addressing and the non-temporal
    /// store path against a heap-backed array; the CXL cache maintenance
    /// instructions are valid on ordinary memory too.
    #[test]
    fn bulk_transfers_round_trip_through_the_shared_array() {
        init_offsets();
        let len = 3 * TRANSFER_CHUNK_U64S + 1_234;
        let (array, _table) = ShmSegmentedU64Array::create(&Global, len);
        let source: Vec<u64> = (0..len as u64)
            .map(|value| value.wrapping_mul(31))
            .collect();

        // Two cacheline-aligned regions with an unaligned length each, as the
        // exchange produces for padded per-destination buckets.
        let first = TRANSFER_CHUNK_U64S + 13;
        let transfers = [
            Transfer {
                shared_begin: 0,
                local_begin: 0,
                len: first,
            },
            Transfer {
                shared_begin: round_up_to_cacheline(first),
                local_begin: first,
                len: len - round_up_to_cacheline(first),
            },
        ];
        let copied: usize = transfers.iter().map(|transfer| transfer.len).sum();
        for threads in [1usize, 4] {
            publish_transfers(&array, &source, &transfers, threads);
            let mut fetched = vec![0u64; len];
            fetch_transfers(&array, &mut fetched, &transfers, threads);
            assert_eq!(fetched[..copied], source[..copied]);
        }
    }

    #[test]
    fn contiguous_pieces_cover_the_range_exactly() {
        init_offsets();
        let (array, _table) = ShmSegmentedU64Array::create(&Global, 4096);
        let pieces: Vec<_> = array.contiguous_pieces(7, 1_000).collect();
        assert_eq!(pieces.iter().map(|&(_, len)| len).sum::<usize>(), 1_000);
        assert_eq!(pieces[0].0, array.segments[0].ptr_at(7));
    }
}
