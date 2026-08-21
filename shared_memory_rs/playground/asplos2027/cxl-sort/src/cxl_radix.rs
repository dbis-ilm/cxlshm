use crate::primitives::{ShmU64Array, alloc_u64_region};
use crate::radix::{BUCKETS, PASSES, radix_pass_parallel};
use crate::utils::gen_keys_range;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;

fn round_up8(value: usize) -> usize {
    value.div_ceil(8) * 8
}

pub struct CxlRadixSort {
    buffers: [ShmU64Array; 2],
    staging: ShmU64Array,
    histograms: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    seed: u64,
    block: usize,
}

unsafe impl Send for CxlRadixSort {}
unsafe impl Sync for CxlRadixSort {}

impl CxlRadixSort {
    pub fn create<A: Allocator>(alloc: &A, n: usize, seed: u64) -> (Self, Cacheline) {
        let nhosts = get_machine_cnt() as usize;
        let block = round_up8(n.div_ceil(nhosts).max(1));
        // Owned ranges are clamped to `n`, so padding the final host's block
        // is unnecessary. At 2^24 keys and three hosts that padding made each
        // buffer 128 MiB + 64 bytes, crossing the bitmap allocator's 128 MiB
        // per-allocation limit.
        let capacity = n.max(1);
        let buffer0 = ShmU64Array::from_cl(alloc_u64_region(alloc, capacity));
        let buffer1 = ShmU64Array::from_cl(alloc_u64_region(alloc, capacity));
        let staging = ShmU64Array::from_cl(alloc_u64_region(alloc, capacity));
        let histograms = ShmU64Array::from_cl(alloc_u64_region(alloc, nhosts * BUCKETS));

        let descriptor = Cacheline {
            d: [
                buffer0.offset(),
                buffer1.offset(),
                staging.offset(),
                histograms.offset(),
                n as u64,
                nhosts as u64,
                seed,
                block as u64,
            ],
        };
        (
            Self {
                buffers: [buffer0, buffer1],
                staging,
                histograms,
                n,
                nhosts,
                myid: get_machine_id(),
                seed,
                block,
            },
            descriptor,
        )
    }

    pub fn attach(descriptor: &Cacheline) -> Self {
        Self {
            buffers: [
                ShmU64Array::from_offset(descriptor.d[0]),
                ShmU64Array::from_offset(descriptor.d[1]),
            ],
            staging: ShmU64Array::from_offset(descriptor.d[2]),
            histograms: ShmU64Array::from_offset(descriptor.d[3]),
            n: descriptor.d[4] as usize,
            nhosts: descriptor.d[5] as usize,
            myid: get_machine_id(),
            seed: descriptor.d[6],
            block: descriptor.d[7] as usize,
        }
    }

    fn owned_range(&self, host: usize) -> (usize, usize) {
        let begin = (host * self.block).min(self.n);
        let end = ((host + 1) * self.block).min(self.n);
        (begin, end)
    }

    pub fn run(&self, threads: usize) {
        let me = (self.myid - 1) as usize;
        let (owned_begin, owned_end) = self.owned_range(me);
        let owned_len = owned_end - owned_begin;

        let initial = gen_keys_range(self.seed, owned_begin, owned_len);
        {
            let _store_timer = CxlMetricTimer::store();
            for (index, &value) in initial.iter().enumerate() {
                self.buffers[0].store_local(owned_begin + index, value);
            }
            self.buffers[0].flush_slice(owned_begin, owned_len);
        }
        barrier_wait_all();

        let mut source_index = 0usize;
        for pass in 0..PASSES {
            let local = {
                let _load_timer = CxlMetricTimer::load();
                self.buffers[source_index].invalidate_slice(owned_begin, owned_len);
                (0..owned_len)
                    .map(|index| self.buffers[source_index].load_local(owned_begin + index))
                    .collect::<Vec<_>>()
            };
            let (ordered, histogram) = radix_pass_parallel(&local, pass, threads);

            {
                let _store_timer = CxlMetricTimer::store();
                for (index, &value) in ordered.iter().enumerate() {
                    self.staging.store_local(owned_begin + index, value);
                }
                self.staging.flush_slice(owned_begin, owned_len);
                let histogram_begin = me * BUCKETS;
                for (bucket, &count) in histogram.iter().enumerate() {
                    self.histograms
                        .store_local(histogram_begin + bucket, count as u64);
                }
                self.histograms.flush_slice(histogram_begin, BUCKETS);
            }
            barrier_wait_all();

            let all_histograms = {
                let _load_timer = CxlMetricTimer::load();
                self.histograms.invalidate_range(self.nhosts * BUCKETS);
                (0..self.nhosts * BUCKETS)
                    .map(|index| self.histograms.load_local(index) as usize)
                    .collect::<Vec<_>>()
            };

            let mut bucket_start = [0usize; BUCKETS];
            let mut global_cursor = 0usize;
            for bucket in 0..BUCKETS {
                bucket_start[bucket] = global_cursor;
                for sender in 0..self.nhosts {
                    global_cursor += all_histograms[sender * BUCKETS + bucket];
                }
            }
            debug_assert_eq!(global_cursor, self.n);

            let mut next_local = vec![0u64; owned_len];
            {
                let _load_timer = CxlMetricTimer::load();
                for bucket in 0..BUCKETS {
                    let mut destination_begin = bucket_start[bucket];
                    for sender in 0..self.nhosts {
                        let sender_histogram =
                            &all_histograms[sender * BUCKETS..(sender + 1) * BUCKETS];
                        let count = sender_histogram[bucket];
                        let destination_end = destination_begin + count;
                        let copy_begin = destination_begin.max(owned_begin);
                        let copy_end = destination_end.min(owned_end);
                        if copy_begin < copy_end {
                            let sender_bucket_offset: usize =
                                sender_histogram[..bucket].iter().sum();
                            let source_begin = sender * self.block
                                + sender_bucket_offset
                                + (copy_begin - destination_begin);
                            let copy_len = copy_end - copy_begin;
                            self.staging.invalidate_slice(source_begin, copy_len);
                            for index in 0..copy_len {
                                next_local[copy_begin - owned_begin + index] =
                                    self.staging.load_local(source_begin + index);
                            }
                        }
                        destination_begin = destination_end;
                    }
                }
            }

            let destination_index = 1 - source_index;
            {
                let _store_timer = CxlMetricTimer::store();
                for (index, &value) in next_local.iter().enumerate() {
                    self.buffers[destination_index].store_local(owned_begin + index, value);
                }
                self.buffers[destination_index].flush_slice(owned_begin, owned_len);
            }
            barrier_wait_all();
            source_index = destination_index;
        }
    }

    pub fn collect(&self) -> Vec<u64> {
        let result_index = PASSES % 2;
        let _load_timer = CxlMetricTimer::load();
        self.buffers[result_index].invalidate_slice(0, self.n);
        (0..self.n)
            .map(|index| self.buffers[result_index].load_local(index))
            .collect()
    }
}
