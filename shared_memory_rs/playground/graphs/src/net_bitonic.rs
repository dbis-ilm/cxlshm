use crate::net::{NetComm, deser_u64, ser_u64};
use crate::utils::par_sort;

// Merge two equal-length ascending runs and keep either the lower or upper half
// (a distributed "compare-exchange" / merge-split). O(n), only touches n items.
fn merge_keep(a: &[u64], b: &[u64], keep_min: bool) -> Vec<u64> {
    let n = a.len();
    let mut out = Vec::with_capacity(n);
    if keep_min {
        let (mut i, mut j) = (0usize, 0usize);
        while out.len() < n {
            if j >= b.len() || (i < a.len() && a[i] <= b[j]) {
                out.push(a[i]);
                i += 1;
            } else {
                out.push(b[j]);
                j += 1;
            }
        }
    } else {
        let (mut i, mut j) = (a.len(), b.len());
        while out.len() < n {
            if j == 0 || (i > 0 && a[i - 1] >= b[j - 1]) {
                i -= 1;
                out.push(a[i]);
            } else {
                j -= 1;
                out.push(b[j]);
            }
        }
        out.reverse();
    }
    out
}

// Distributed bitonic sort over the standard-network engine. `p` ranks (a power
// of 2) each hold an equal block; the bitonic network runs log^2(p) pairwise
// compare-exchange rounds, each a full-block exchange with the XOR partner.
// Every block stays sorted ascending, so concatenating ranks 0..p gives the
// globally sorted array. Returns it on rank 0.
pub fn net_bitonic(comm: &mut NetComm, keys: &[u64], threads: usize) -> Option<Vec<u64>> {
    let p = comm.nranks;
    let me = comm.rank;
    assert!(p.is_power_of_two(), "bitonic requires a power-of-2 rank count (got {p})");

    let mut local = par_sort(keys.to_vec(), threads);

    let mut k = 2;
    while k <= p {
        let mut j = k >> 1;
        while j > 0 {
            let partner = me ^ j;
            // Ascending sub-network unless bit `k` of our rank is set.
            let ascending = (me & k) == 0;
            let keep_min = if ascending { me < partner } else { me > partner };

            let mut out = vec![Vec::new(); p];
            out[partner] = ser_u64(&local);
            let inb = comm.exchange(&out);
            let other = deser_u64(&inb[partner]);

            local = merge_keep(&local, &other, keep_min);
            j >>= 1;
        }
        k <<= 1;
    }

    let owned = ser_u64(&local);
    let parts = comm.gather_to_root(&owned);
    if me == 0 {
        let mut full: Vec<u64> = Vec::new();
        for r in 0..p {
            full.extend(deser_u64(&parts[r]));
        }
        Some(full)
    } else {
        None
    }
}
