pub const CACHELINE_SIZE: usize = 64;

pub type SegmentOffset = u64;

/// Should be created from a pointer created from mmap.
///
/// Once a cacheline is loaded even when just the first byte was accessed the whole line should be present in the cache.
/// So its safe to access any byte when any load has fetched only parts of the line.
///
/// NOTE: if we change anything here we need to check if the cbindgen code in the cbindgen.toml is still matching.
/// At the time of writing the tool couldnt emit the type itself.
/// cbindgen:no-export
#[repr(C, align(64))]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Cacheline {
    pub d: [u64; 8],
}

impl Cacheline {
    pub fn from_b0(b0: u64) -> Self {
        Cacheline {
            d: [b0, 0, 0, 0, 0, 0, 0, 0],
        }
    }
    pub fn empty() -> Self {
        Cacheline {
            d: [0, 0, 0, 0, 0, 0, 0, 0],
        }
    }

    pub fn print_hex(c: *mut Cacheline) {
        print!("{c:p}: ");
        let v = unsafe { c.as_ref().unwrap() };
        for i in 0..8 {
            print!("{:#010x} ", v.d[i]);
        }
        println!("");
    }

    /// Calculates the containing cacheline of the given pointer
    pub fn to_containing_cl(ptr: *mut u8) -> *mut Cacheline {
        (ptr as usize & !(CACHELINE_SIZE - 1)) as *mut Cacheline
    }
}
