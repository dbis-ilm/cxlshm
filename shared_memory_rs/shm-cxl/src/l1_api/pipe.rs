use crate::cxl::CXLSharedState;
use crate::cxl_write_sync;
use crate::host::MAX_HOSTS;
use crate::l0_api::cxl_mutex::{PetersonLightLock, TournamentPetersonLock};
use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::cxl_primitives::cxl_read_cacheline_sync;
use crate::l0_api::cxl_ring_buffer::{CXLRingBuffer, RingError};
use anyhow::Result;
use llfree::TreesLock;
use log::{debug, trace};

pub const MAX_PIPES: usize = 256;

#[derive(Default, Debug)]
pub struct Pipe {
    base: *mut Cacheline,
    rx: CXLRingBuffer,
    tx: CXLRingBuffer,
}

impl Pipe {
    pub fn get_id(&self) -> u64 {
        cxl_read_cacheline_sync(self.base).d[0] as u64
    }

    fn set_id(&self, id: u64) {
        cxl_write_sync!((self.base, 0, id));
    }

    pub fn try_push(&mut self, data: &Cacheline) -> Result<(), RingError> {
        self.tx.try_push(data)
    }

    pub fn try_pop(&mut self) -> Result<Cacheline, RingError> {
        self.rx.try_pop()
    }

    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        let rx = CXLRingBuffer::from_cl(unsafe { base_cl.add(1) });
        let tx = CXLRingBuffer::from_cl(unsafe {
            base_cl.add(1 + rx.required_cxl_shared_state_cachelines())
        });
        let id = cxl_read_cacheline_sync(base_cl).d[0];
        let is_other = cxl_read_cacheline_sync(base_cl).d[1];
        // assert!() /7 TODO assert is_other <=1
        cxl_write_sync!((base_cl, 1, is_other + 1));
        if is_other > 0 {
            Pipe {
                base: base_cl,
                rx: tx,
                tx: rx,
            }
        } else {
            Pipe {
                base: base_cl,
                rx: rx,
                tx: tx,
            }
        }
    }

    pub fn destroy(&self) {
        let refcnt = cxl_read_cacheline_sync(self.base).d[1];
        if refcnt > 0 {
            cxl_write_sync!((self.base, 1, refcnt - 1));
        } // TODO else throw because of double destroy
    }

    pub fn clear(base_cl: *mut Cacheline) {
        cxl_write_sync!((base_cl => [ (0,0) , (1,0u64)]));
        unsafe {
            CXLRingBuffer::clear(base_cl.add(1));
            CXLRingBuffer::clear(
                base_cl.add(1 + CXLRingBuffer::required_cxl_shared_state_cachelines_static()),
            );
        }
        //let total = Pipe::default().required_cxl_shared_state_cachelines();
        //for i in 0..total {
        //    cl_set_zero(unsafe { base_cl.add(i) });
        //}
    }

    pub fn init(base_cl: *mut Cacheline, id: u64) -> Self {
        trace!("init(pipe {id:?})");

        let p = Pipe::from_cl(base_cl);

        p.set_id(id);

        p
    }
}

impl CXLSharedState for Pipe {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        // ID + (2 * cacheline of a ringbuffer)
        1 + (2 * CXLRingBuffer::required_cxl_shared_state_cachelines_static())
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        Pipe::required_cxl_shared_state_cachelines_static()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NamedPipes {
    header: *mut Cacheline,
    cl_lock: *mut Cacheline,
    lock: TournamentPetersonLock,
    cl_pipes: *mut Cacheline,
}

impl NamedPipes {
    pub fn init(base: *mut Cacheline) -> Self {
        let header = base;
        cxl_write_sync!((header => [ (0,MAX_HOSTS), (0,MAX_PIPES) ]));
        let mut next_cl = unsafe { base.add(1) };

        let cl_lock = next_cl;
        let tpl = TournamentPetersonLock::init(cl_lock, MAX_HOSTS);
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        let pipe_size = Pipe::default().required_cxl_shared_state_cachelines();
        for n in 0..MAX_PIPES {
            Pipe::clear(unsafe { next_cl.add(n * pipe_size) });
        }

        NamedPipes {
            header,
            cl_lock,
            lock: tpl,
            cl_pipes: next_cl,
        }
    }

    pub fn from_cl(base: *mut Cacheline) -> Self {
        let header = cxl_read_cacheline_sync(base);
        let _hosts = header.d[0];
        let _pipes = header.d[1];

        let mut next_cl = unsafe { base.add(1) };

        let cl_lock = next_cl;
        let tpl = TournamentPetersonLock::from_cl(cl_lock);
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        Self {
            header: base,
            cl_lock,
            lock: tpl,
            cl_pipes: next_cl,
        }
    }

    pub fn get_or_create_pipe(&self, id: u64) -> Option<Pipe> {
        debug!("get_or_create_pipe({id})");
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
                debug!("found id {id} @ {n}");
                let p = Pipe::from_cl(unsafe { self.cl_pipes.add(offset) });
                self.lock.unlock();
                return Some(p);
            }
        }
        if free == usize::MAX {
            debug!("no slot");
            self.lock.unlock();
            return None;
        }

        debug!(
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
                * PetersonLightLock::required_cxl_shared_state_cachelines_static());
        1 + tlspace + Pipe::required_cxl_shared_state_cachelines_static() * MAX_PIPES
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // Header + lock + MAX_PIPES * Pipe
        1 + self.lock.required_cxl_shared_state_cachelines()
            + Pipe::required_cxl_shared_state_cachelines_static() * MAX_PIPES
    }
}

unsafe impl Send for NamedPipes {}
unsafe impl Sync for NamedPipes {}

#[cfg(test)]
mod test {
    use super::*;
    use crate::l0_api::cxl_primitives::Cacheline;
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
