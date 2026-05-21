use crate::cxl_write;
use crate::l0_api::cxl_primitives::cxl_read_cacheline;
use crate::l0_api::cxl_primitives::{CXLSharedState, Cacheline, cl_set_zero,};
use crate::l0_api::cxl_ring_buffer::{CXLRingBuffer, RingError};
use crate::l0_api::host::{self, PeerID, PeerMachineID};
use crate::l1_api::cxl::PersistantDataStructs;
use crate::l0_api::cxl_mutex::CXLMutex;

use crate::l0_api::cxl_mutex::TournamentPetersonLock;
use llfree::TreesLock;
use anyhow::{Result, anyhow};
use log::{debug, trace};
use std::time::{Duration, Instant};

pub const MAX_PIPES: usize = 256;

#[derive(Default,Debug)]
pub struct Pipe {
    base: *mut Cacheline,
    rx : CXLRingBuffer,
    tx : CXLRingBuffer
}

impl Pipe {
    pub fn get_id(&self) -> u64 {
        cxl_read_cacheline(self.base).d[0] as u64
    }

    fn set_id(&self, id:u64){
        cxl_write!((self.base, 0,id));
    }


    pub fn try_push(&mut self,data : &Cacheline) -> Result<(), RingError> {
        self.tx.try_push(data)
    }

    pub fn try_pop(& mut self) -> Result<Cacheline, RingError> {
        self.rx.try_pop()
    }

    
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        let rx=CXLRingBuffer::from_cl(unsafe {base_cl.add(1)});
        let tx = CXLRingBuffer::from_cl(unsafe {
            base_cl.add(1 + rx.required_cxl_shared_state_cachelines())
        });
        let id=cxl_read_cacheline(base_cl).d[0];
        let is_other = cxl_read_cacheline(base_cl).d[1];
        // assert!() /7 TODO assert is_other <=1
        cxl_write!((base_cl, 1,is_other+1));
        if is_other>0 {
            Pipe { base: base_cl, rx: tx, tx: rx}
        }
        else {
            Pipe { base: base_cl, rx: rx, tx: tx}
        }
    }

    pub fn destroy(&self) {
        let refcnt=cxl_read_cacheline(self.base).d[1];
        if refcnt>0 {
            cxl_write!((self.base, 1,refcnt-1));
        } // TODO else throw because of double destroy

    }
    
    pub fn clear(base_cl: *mut Cacheline)
    {
        cxl_write!((base_cl => [ (0,0) , (1,0u64)]));
        unsafe {
            CXLRingBuffer::clear(base_cl.add(1));
            CXLRingBuffer::clear(
                base_cl.add(1 + CXLRingBuffer::default().required_cxl_shared_state_cachelines())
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
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // ID + 2* ringbuffer
        let rb=CXLRingBuffer::default();
        1 + 2* rb.required_cxl_shared_state_cachelines()
    }
}





//pub fn init_named_pipe_structs<T: CXLMutex>(lock:T, base: *mut Cacheline)
pub fn init_named_pipe_structs(lock:TournamentPetersonLock, base: *mut Cacheline)
{
    let dummyp=Pipe::default();
    for n in 0..MAX_PIPES {
        Pipe::clear(unsafe {base.add(n*dummyp.required_cxl_shared_state_cachelines())});
    }
}

pub fn init_named_pipe_persistantdata(pds: &PersistantDataStructs)
{
    init_named_pipe_structs(pds.npl,pds.cl_named_pipes_base)
}

//pub fn get_or_create_pipe<T: CXLMutex>(lock:T, base: *mut Cacheline,id:u64) -> Pipe
pub fn get_or_create_pipe(lock:TournamentPetersonLock, base: *mut Cacheline,id:u64) -> Pipe
{
    let mut free = usize::MAX as usize;
    lock.lock();
    for n in 0..MAX_PIPES {
        let offset=Pipe::default().required_cxl_shared_state_cachelines()*n;
        let cl=cxl_read_cacheline(unsafe {base.add(offset)});
        let npid=cl.d[0];
        let refcnt = cl.d[1];
        //println!("looking at entry {n} : {npid} , refcnt {refcnt}, {free}");
        if (free==usize::MAX) && (refcnt==0)
        {
            //println!("found free @ {offset} , {n}");
            free=offset;
        }
        if refcnt>0 && npid==id
        { 
            println!("found id {id} @ {offset}");
            let p=Pipe::from_cl(unsafe {base.add(offset)});
            lock.unlock();
            return p
        }    
    }
    println!("free slot @ {free}");
    if free == usize::MAX 
    {
        lock.unlock();
        return Pipe::default();
    }
    // id not found

    let p=Pipe::init(unsafe {base.add(free)},id);
    lock.unlock();
    return p
}


pub fn get_or_create_pipe_persistantdata(pds: &PersistantDataStructs, id:u64) -> Pipe
{
    get_or_create_pipe(pds.npl,pds.cl_named_pipes_base,id)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::l0_api::cxl_mutex::TournamentPetersonLock;
    use crate::l0_api::cxl_primitives::{Cacheline, CXLSharedState};
    use crate::l0_api::host::MAX_HOSTS;
    use crate::utils::open_test_cxl_dev;
    use std::env;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn pingpong_paired_channels() {
        let force_reset = env::var("RESET")
            .map(|v| v != "0")
            .unwrap_or(true);
        println!("Reset? {force_reset}");

        let (base, _) = open_test_cxl_dev();
        let base = unsafe { base.add(16 * 1024) };

        let lock = if force_reset {
            TournamentPetersonLock::init(base, MAX_HOSTS)
        } else {
            TournamentPetersonLock::from_cl(base)
        };

        let next_cl = unsafe { base.add(lock.required_cxl_shared_state_cachelines()) };
        assert!(next_cl as usize % 64 == 0);

        let named_pipes_cl = next_cl;
        if force_reset {
            init_named_pipe_structs(lock, named_pipes_cl);
        }

        let hidden_namedpipe = named_pipes_cl as usize;
        let channels: Vec<u64> = vec![10, 10, 20, 20];

        let mut threads = vec![];
        for c in channels {
            threads.push(thread::spawn(move || {
                let named_pipes = hidden_namedpipe as *mut Cacheline;
                let mut myc = get_or_create_pipe(lock, named_pipes, c);

                for n in 0..64 {
                    while myc.try_push(&Cacheline::from_b0(c + n)).is_err() {}
                    let r = loop {
                        if let Ok(cl) = myc.try_pop() { break cl; }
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
