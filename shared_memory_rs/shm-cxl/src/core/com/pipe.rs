use crate::core::host::MAX_HOSTS;
use crate::core::mutex::CXLMutex;
use crate::core::{CXLRingBuffer, Cacheline, RingError, cxl_read_cacheline_sync};
use crate::cxl::{CXLSharedState, cxl_typed_new_sync};
use crate::cxl_write_sync;
use anyhow::Result;
use llfree::TreesLock;
use log::{debug, trace};

pub const MAX_PIPES: usize = 12;//256;

const PIPE_ID_IDX: usize = 7;

#[derive(Debug)]
pub struct Pipe {
    base_cl: *mut Cacheline,
    rx: CXLRingBuffer,
    tx: CXLRingBuffer,
}

impl Pipe {
    /// If id == 0 -> this Pipe is not used yet.
    #[inline]
    pub fn get_id(&self) -> u64 {
        cxl_read_cacheline_sync(self.base_cl).d[PIPE_ID_IDX] as u64
    }
    #[inline]
    pub fn try_push(&mut self, data: &Cacheline) -> Result<(), RingError> {
        self.tx.try_push(data)
    }
    #[inline]
    pub fn try_pop(&mut self) -> Result<Cacheline, RingError> {
        self.rx.try_pop()
    }

    /// Creates a RingBuffer Pair
    pub fn init(base_cl: *mut Cacheline, id: u64) -> Self {
        debug!("Pipe::init(base_cl={base_cl:p}, id={id:?})");

        cxl_typed_new_sync::<Self>(base_cl);
        cxl_write_sync!((base_cl, PIPE_ID_IDX, id));

        let rx_cl = unsafe {base_cl.add(1)};
        let rx = CXLRingBuffer::init(rx_cl);

        let tx_cl = unsafe {rx_cl.add(rx.required_cxl_shared_state_cachelines())};
        let tx = CXLRingBuffer::init(tx_cl);

        Pipe { base_cl, rx, tx }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline) -> Self {
        debug!("Pipe::from_cl_sync(base_cl={base_cl:p})");
        let rx = CXLRingBuffer::from_cl_sync(unsafe { base_cl.add(1) }).unwrap();
        let tx = CXLRingBuffer::from_cl_sync(unsafe {
            base_cl.add(1 + rx.required_cxl_shared_state_cachelines())
        })
        .unwrap();
        let id = cxl_read_cacheline_sync(base_cl).d[0];
        let is_other = cxl_read_cacheline_sync(base_cl).d[1];
        // assert!() /7 TODO assert is_other <=1
        cxl_write_sync!((base_cl, 1, is_other + 1));
        if is_other > 0 {
            Pipe {
                base_cl,
                rx: tx,
                tx: rx,
            }
        } else {
            Pipe {
                base_cl,
                rx: rx,
                tx: tx,
            }
        }
    }

    pub fn destroy(&self) {
        // TODO use the drop guard instead of this
        let refcnt = cxl_read_cacheline_sync(self.base_cl).d[1];
        if refcnt > 0 {
            cxl_write_sync!((self.base_cl, 1, refcnt - 1));
        } // TODO else throw because of double destroy
    }

    pub fn clear(&self) {
        cxl_write_sync!((self.base_cl => [ (0,0) , (1,0u64)]));
        self.tx.clear_sync();
        self.rx.clear_sync();
    }
}

impl CXLSharedState for Pipe {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        // ID + (2 * cacheline of a ringbuffer)
        1 + (2 * CXLRingBuffer::required_cxl_shared_state_cachelines_static())
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        Pipe::required_cxl_shared_state_cachelines_static()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        Pipe::required_cxl_shared_state_cachelines_static()
    }
    fn get_cxl_type_id() -> u64 {
        0x12344321
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NamedPipes {
    header: *mut Cacheline,
    cl_lock: *mut Cacheline,
    lock: CXLMutex,
    cl_pipes: *mut Cacheline,
}

impl NamedPipes {
    ///
    pub fn init(base_cl: *mut Cacheline) -> Self {
        debug!("NamedPipes::init(base_cl={base_cl:p})");
        let header = base_cl;
        cxl_write_sync!((header => [ (0,MAX_HOSTS), (0,MAX_PIPES) ]));
        let mut next_cl = unsafe { base_cl.add(1) };

        let cl_lock = next_cl;
        let tpl = CXLMutex::init(cl_lock, MAX_HOSTS);
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        let pipe_size = Pipe::required_cxl_shared_state_cachelines_static();
        for n in 0..MAX_PIPES {
            Pipe::init(unsafe { next_cl.add(n * pipe_size) }, 0);
        }

        NamedPipes {
            header,
            cl_lock,
            lock: tpl,
            cl_pipes: next_cl,
        }
    }

    ///
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        debug!("NamedPipes::from_cl(base_cl={base_cl:p})");
        let header = cxl_read_cacheline_sync(base_cl);
        let _hosts = header.d[0];
        let _pipes = header.d[1];

        let mut next_cl = unsafe { base_cl.add(1) };

        let cl_lock = next_cl;
        let tpl = CXLMutex::from_cl_sync(cl_lock).unwrap();
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        Self {
            header: base_cl,
            cl_lock,
            lock: tpl,
            cl_pipes: next_cl,
        }
    }

    pub fn get_or_create_pipe(&self, id: u64) -> Option<Pipe> {
        debug!("NamedPipes::get_or_create_pipe(id={id})");
        let mut free = usize::MAX as usize;
        self.lock.lock();
        for n in 0..MAX_PIPES {
            let offset = Pipe::required_cxl_shared_state_cachelines_static() * n;
            let cl = cxl_read_cacheline_sync(unsafe { self.cl_pipes.add(offset) });
            let npid = cl.d[0];
            let refcnt = cl.d[1];
            //debug!("looking @ {n}: {npid}, refcnt {refcnt}, {free}");
            if (refcnt == 0) && (free == usize::MAX) {
                free = offset;
            }
            if (refcnt > 0) && (npid == id) {
                trace!("found id {id} @ {n}");
                let p = Pipe::from_cl_sync(unsafe { self.cl_pipes.add(offset) });
                self.lock.unlock();
                return Some(p);
            }
        }
        if free == usize::MAX {
            trace!("no slot");
            self.lock.unlock();
            return None;
        }

        trace!(
            "using free slot @ {}",
            free / Pipe::required_cxl_shared_state_cachelines_static()
        );
        let p = Pipe::init(unsafe { self.cl_pipes.add(free) }, id);
        self.lock.unlock();
        Some(p)
    }
}

impl CXLSharedState for NamedPipes {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        //unimplemented!(); // returns worst-case storage for this use-case (we don't need sync for more than MAX_HOST!
        let tlspace = 1
            + ((MAX_HOSTS + MAX_HOSTS / 2)
                * CXLMutex::required_cxl_shared_state_cachelines_static());
        1 + tlspace + Pipe::required_cxl_shared_state_cachelines_static() * MAX_PIPES
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!();
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // Header + lock + MAX_PIPES * Pipe
        1 + self.lock.required_cxl_shared_state_cachelines()
            + Pipe::required_cxl_shared_state_cachelines_static() * MAX_PIPES
    }
    fn get_cxl_type_id() -> u64 {
        0x789456
    }
}

unsafe impl Send for NamedPipes {}
unsafe impl Sync for NamedPipes {}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::Cacheline;
    use crate::utils::open_test_cxl_dev;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn pingpong_paired_channels() {
        let (base, _) = open_test_cxl_dev();
        let base = unsafe { base.add(16 * 1024) };

        NamedPipes::init(base);

        let mem_ptr = base as usize;

        let channels: Vec<u64> = vec![10, 10, 20, 20];

        let mut threads = vec![];
        for c in channels {
            threads.push(thread::spawn(move || {
                let named_pipes = NamedPipes::from_cl(mem_ptr as *mut Cacheline);

                let mut myc = named_pipes.get_or_create_pipe(c).unwrap();

                for n in 0..64 {
                    while myc.try_push(&Cacheline::from_b0(c + n)).is_err() {}
                    let r = loop {
                        if let Ok(cl) = myc.try_pop() {
                            break cl;
                        }
                    };
                    assert_eq!(c + n, r.d[0]);
                }
            }));
            thread::sleep(Duration::from_millis(100));
        }

        for t in threads {
            t.join().unwrap();
        }
    }
}
