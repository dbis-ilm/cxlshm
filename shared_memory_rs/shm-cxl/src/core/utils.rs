/// Should be created from a pointer created from mmap.
///
/// Once a cacheline is loaded even when just the first byte was accessed the whole line should be present in the cache.
/// So its safe to access any byte when any load has fetched only parts of the line.
#[repr(C, align(64))]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Cacheline {
    pub d: [u64; 8],
}

impl Cacheline {
    pub fn from_b0(b0: u64) -> Self {
        Cacheline { d: [b0,0,0,0,0,0,0,0]
        }
    }
    pub fn empty() -> Self {
        Cacheline { d: [0,0,0,0,0,0,0,0] }
    }

    pub fn print_hex(c: *mut Cacheline) {
        print!("{c:p}: ");
        let v = unsafe { c.as_ref().unwrap() };
        for i in 0..8 {
            print!("{:#010x} ", v.d[i]);
        }
        println!("");
    }
}
