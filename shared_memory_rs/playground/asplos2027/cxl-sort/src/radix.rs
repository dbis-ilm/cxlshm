pub const RADIX_BITS: usize = 8;
pub const BUCKETS: usize = 1 << RADIX_BITS;
pub const PASSES: usize = u64::BITS as usize / RADIX_BITS;

struct SharedMutPtr(*mut u64);

unsafe impl Send for SharedMutPtr {}
unsafe impl Sync for SharedMutPtr {}

impl SharedMutPtr {
    #[inline]
    unsafe fn write(&self, index: usize, value: u64) {
        unsafe { *self.0.add(index) = value };
    }
}

#[inline]
pub fn digit(value: u64, pass: usize) -> usize {
    ((value >> (pass * RADIX_BITS)) & (BUCKETS as u64 - 1)) as usize
}

/// One stable, threaded LSD radix pass.
///
/// Each worker counts a contiguous input range. Bucket offsets include all
/// earlier buckets and all earlier workers in the same bucket, which gives
/// every worker a disjoint output range while retaining global stability.
pub fn radix_pass_parallel(
    input: &[u64],
    pass: usize,
    requested_threads: usize,
) -> (Vec<u64>, [usize; BUCKETS]) {
    assert!(pass < PASSES);
    if input.is_empty() {
        return (Vec::new(), [0; BUCKETS]);
    }

    let threads = requested_threads.max(1).min(input.len());
    let histograms: Vec<[usize; BUCKETS]> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|worker| {
                let begin = input.len() * worker / threads;
                let end = input.len() * (worker + 1) / threads;
                scope.spawn(move || {
                    let mut histogram = [0usize; BUCKETS];
                    for &value in &input[begin..end] {
                        histogram[digit(value, pass)] += 1;
                    }
                    histogram
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let mut totals = [0usize; BUCKETS];
    for histogram in &histograms {
        for bucket in 0..BUCKETS {
            totals[bucket] += histogram[bucket];
        }
    }

    let mut offsets = vec![[0usize; BUCKETS]; threads];
    let mut bucket_begin = 0usize;
    for bucket in 0..BUCKETS {
        let mut cursor = bucket_begin;
        for worker in 0..threads {
            offsets[worker][bucket] = cursor;
            cursor += histograms[worker][bucket];
        }
        bucket_begin = cursor;
    }

    let mut output = vec![0u64; input.len()];
    let output_ptr = SharedMutPtr(output.as_mut_ptr());
    std::thread::scope(|scope| {
        let output_ptr = &output_ptr;
        for (worker, worker_offsets) in offsets.into_iter().enumerate() {
            let begin = input.len() * worker / threads;
            let end = input.len() * (worker + 1) / threads;
            scope.spawn(move || {
                let mut positions = worker_offsets;
                for &value in &input[begin..end] {
                    let bucket = digit(value, pass);
                    let position = positions[bucket];
                    unsafe { output_ptr.write(position, value) };
                    positions[bucket] += 1;
                }
            });
        }
    });

    (output, totals)
}

pub fn radix_sort_parallel(mut values: Vec<u64>, threads: usize) -> Vec<u64> {
    for pass in 0..PASSES {
        values = radix_pass_parallel(&values, pass, threads).0;
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threaded_radix_matches_standard_sort() {
        let mut state = 0x1234_5678_9abc_def1u64;
        let values: Vec<u64> = (0..20_003)
            .map(|index| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                if index % 17 == 0 { 42 } else { state }
            })
            .collect();
        let mut expected = values.clone();
        expected.sort_unstable();
        assert_eq!(radix_sort_parallel(values, 7), expected);
    }

    #[test]
    fn handles_empty_and_small_inputs() {
        assert_eq!(radix_sort_parallel(Vec::new(), 8), Vec::<u64>::new());
        assert_eq!(radix_sort_parallel(vec![3, 1, 2, 1], 16), vec![1, 1, 2, 3]);
    }
}
