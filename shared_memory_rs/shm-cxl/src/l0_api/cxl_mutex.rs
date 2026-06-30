use crate::cxl::{CXLSharedState, cl_to_offset};
use crate::cxl_write_sync;
use crate::host::{MAX_HOSTS, PeerID, get_machine_id};
use crate::l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline_sync};
use crate::l0_api::cxl_primitives::{cl_set_zero_sync, cxl_write_cl_sync};
use llfree::TreesLock;
use log::trace;
use std::panic;

/*
 * TODO add ability to set bit index for a lock
 * -> allows multiple different locks within the same data structure!
 *
 */

/// Mutex is a lock that guarantees mutual exclusion when used on CXL shared memory.
/// lock/unclock a blocking.
///
pub trait CXLMutex {
    /// By default all CXL shared memory locks will use consective cacheline starting from the given base_ptr.
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>>
    where
        Self: Sized;
    /// Blocking call to get the lock.
    fn lock(&self);
    /// Unlock the lock.
    fn unlock(&self);
}

/// Implementations
///
/// 2 Hosts Locks
///

/// At the moment we only support two participants for a CXL shared memory lock.
const MAX_ID: usize = 2;

/// Implementaiton of a classic Dekker mutex Algorithm.
#[derive(Debug)]
pub struct DekkersLock {
    /// local ID
    id: usize,
    /// CXL resident memory
    turn: *mut Cacheline,
    wants_to_enter: [*mut Cacheline; MAX_ID],
}

impl CXLMutex for DekkersLock {
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>> {
        let id = PeerID::whoami();

        let l = DekkersLock {
            id: (id.machine_id % 2) as usize,
            turn: base_ptr,
            wants_to_enter: [unsafe { base_ptr.offset(1) }, unsafe { base_ptr.offset(2) }],
        };

        cxl_write_sync!((l.wants_to_enter[l.id], 0), (l.turn, 0));

        Ok(l)
    }
    fn lock(&self) {
        let other_id: u64 = self.id as u64 ^ 1;

        cxl_write_sync!((self.wants_to_enter[self.id], 1));

        while cxl_read_cacheline_sync(self.wants_to_enter[other_id as usize]).d[0] != 0 {
            if cxl_read_cacheline_sync(self.turn).d[0] == other_id {
                cxl_write_sync!((self.wants_to_enter[self.id], 0));

                while cxl_read_cacheline_sync(self.turn).d[0] == other_id {}

                cxl_write_sync!((self.wants_to_enter[self.id], 1));
            }
        }
    }
    fn unlock(&self) {
        cxl_write_sync!(
            (self.wants_to_enter[self.id], 0),
            (self.turn, self.id as u64 ^ 1)
        );
    }
}

/// All state is stored on CXL so its safe to send pointer around as long
/// as we dont remove the lock from the shared memory.
unsafe impl Send for DekkersLock {}
unsafe impl Sync for DekkersLock {}

/// Implementaiton of a Peterson mutex Algorithm.
/// TODO apparently not correct on non x86 ISA? -> https://github.com/hernanponcedeleon/Dat3M
#[derive(Copy, Clone, Debug)]
pub struct PetersonLock {
    /// local ID
    id: usize,
    /// CXL resident memory
    flags: [*mut Cacheline; MAX_ID],
    turn: *mut Cacheline,
}
impl CXLMutex for PetersonLock {
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>> {
        let l = PetersonLock {
            id: (PeerID::whoami().machine_id % 2) as usize,
            turn: base_ptr,
            flags: [unsafe { base_ptr.offset(1) }, unsafe { base_ptr.offset(2) }],
        };

        cxl_write_sync![(l.flags[l.id], 0), (l.turn, 0)];

        Ok(l)
    }
    fn lock(&self) {
        trace!(">> lock({:?})", self.id);
        let other_id: u64 = self.id as u64 ^ 1;

        cxl_write_sync!((self.flags[self.id], 1), (self.turn, other_id));

        while cxl_read_cacheline_sync(self.flags[other_id as usize]).d[0] == 1
            && cxl_read_cacheline_sync(self.turn).d[0] == other_id
        {}
    }
    fn unlock(&self) {
        trace!(">> unlock({:?})", self.id);
        cxl_write_sync!((self.flags[self.id], 0));
    }
}

impl PetersonLock {
    pub fn print_state(&self) {
        Cacheline::print_hex(self.turn);
        Cacheline::print_hex(self.flags[0]);
        Cacheline::print_hex(self.flags[1]);
    }
}

/// All state is stored on CXL so its safe to send pointer around as long
/// as we dont remove the lock from the shared memory.
unsafe impl Send for PetersonLock {}
unsafe impl Sync for PetersonLock {}

//impl TreesLock for PetersonLock {
//    fn lock(&self) {
//        CXLMutex::lock(self)
//    }
//    fn unlock(&self) {
//        CXLMutex::unlock(self)
//    }
//}

pub struct BakeryLock {
    myid: u16,
    entering: [*mut Cacheline; MAX_HOSTS],
    number: [*mut Cacheline; MAX_HOSTS],
}

impl BakeryLock {
    pub fn init(base_ptr: *mut Cacheline) -> BakeryLock {
        let mut r = BakeryLock {
            myid: get_machine_id() - 1,
            entering: [base_ptr; MAX_HOSTS],
            number: [base_ptr; MAX_HOSTS],
        };
        for i in 0..MAX_HOSTS {
            r.entering[i] = unsafe { base_ptr.add(i) };
            r.number[i] = unsafe { base_ptr.add(i + MAX_HOSTS) };
            cxl_write_cl_sync(r.number[i], &Cacheline::from_b0(0));
            cxl_write_cl_sync(r.entering[i], &Cacheline::from_b0(0));
        }
        //cxl_write_cl(r.entering[r.myid as usize], &Cacheline::from_b0(0));
        r
    }
    /// Blocking call to get the lock.
    pub fn lock(&self) {
        cxl_write_cl_sync(self.entering[self.myid as usize], &Cacheline::from_b0(1));
        let mut m = 0u64;
        for i in 0..MAX_HOSTS {
            let n = cxl_read_cacheline_sync(self.number[i]).d[0];
            if n > m {
                m = n;
            }
        }
        m = m + 1;
        cxl_write_cl_sync(
            self.number[self.myid as usize],
            &Cacheline::from_b0((m).into()),
        );
        //#[cfg(target_arch = "x86_64")]
        //std::arch::asm!("sfence", options(nostack, preserves_flags));
        //#[cfg(target_arch = "x86_64")]
        //std::arch::asm!("mfence", options(nostack, preserves_flags));
        //#[cfg(target_arch = "x86_64")]
        //std::arch::asm!("lfence", options(nostack, preserves_flags));
        //if m!=cxl_read_cacheline(self.number[self.myid as usize]).d[0] { //validate number
        //    println!("My number: {m}");
        //}
        cxl_write_cl_sync(self.entering[self.myid as usize], &Cacheline::from_b0(0));
        for i in 0..MAX_HOSTS {
            while cxl_read_cacheline_sync(self.entering[i]).d[0] != 0 {}
            let mut num = cxl_read_cacheline_sync(self.number[i]).d[0];
            while (num != 0) && ((num < m) || ((num == m) && (i < self.myid.into()))) {
                num = cxl_read_cacheline_sync(self.number[i]).d[0];
            }
        }
    }

    /// Unlock the lock.
    pub fn unlock(&self) {
        cxl_write_cl_sync(self.number[self.myid as usize], &Cacheline::from_b0(0));
    }
}

//##########################
//  Tests
//#########################

#[cfg(test)]
mod test_two_hosts {
    use std::thread;

    use crate::{
        host,
        cxl_write_sync,
        l0_api::{
            cxl_mutex::{CXLMutex, PetersonLock},
            cxl_primitives::{Cacheline, cl_set_sync, cxl_read_cacheline_sync},
        },
        utils::open_test_cxl_dev,
    };

    #[test]
    fn peterson() {
        let (mem, _) = open_test_cxl_dev();

        // Set the lock cachelines to something wrong
        cl_set_sync(mem, 0x10101);
        cl_set_sync(unsafe { mem.add(1) }, 0x10101);
        cl_set_sync(unsafe { mem.add(2) }, 0x10101);
        let counter = unsafe { mem.add(4) };
        cxl_write_sync!((counter, 0));

        host::set_machine_id(1);

        //
        let lock = PetersonLock::init(mem).unwrap();
        lock.print_state();

        lock.lock();
        cxl_write_sync!((counter, cxl_read_cacheline_sync(counter).d[0] + 1));
        lock.unlock();

        lock.print_state();
        Cacheline::print_hex(counter);

        lock.lock();
        cxl_write_sync!((counter, cxl_read_cacheline_sync(counter).d[0] + 1));
        lock.unlock();

        lock.print_state();
        Cacheline::print_hex(counter);

        println!("<<+>>");

        // New thread acts as host B
        let mem_u = mem as usize;
        let counter_u = counter as usize;
        let h = thread::spawn(move || {
            let mem_ptr = mem_u as *mut Cacheline;
            let counter_ptr = counter_u as *mut Cacheline;

            let barrier_b = unsafe { mem_ptr.add(4) };

            host::set_machine_id(2);
            let lock_b = PetersonLock::init(mem_ptr).unwrap();

            lock_b.lock();
            cxl_write_sync!((counter_ptr, cxl_read_cacheline_sync(counter_ptr).d[0] + 1));
            lock_b.unlock();

            while cxl_read_cacheline_sync(barrier_b).d[0] == 3 {}

            println!("<<+B+>>");
        });

        // Await the barrier
        while cxl_read_cacheline_sync(counter).d[0] == 2 {}

        // We act as host A
        lock.lock();
        cxl_write_sync!((counter, cxl_read_cacheline_sync(counter).d[0] + 1));
        lock.unlock();

        println!("<<+A+>>");
        h.join().unwrap();

        Cacheline::print_hex(counter);
        assert!(cxl_read_cacheline_sync(counter).d[0] == 4);
    }
}

///
/// N Host Locks
///

const LOCKED: u64 = 0x1;
const UNLOCKED: u64 = 0x0;

///
#[derive(Debug)]
pub struct PetersonLightLock {
    prev_index: usize,
    state: *mut Cacheline,
}

impl PetersonLightLock {
    pub fn from_ptr(addr: *mut Cacheline, prev_index: usize) -> Self {
        PetersonLightLock {
            prev_index,
            state: addr,
        }
    }

    #[inline]
    fn turn(&self) -> *mut Cacheline {
        self.state
    }
    #[inline]
    fn flag_0(&self) -> *mut Cacheline {
        unsafe { self.state.add(1) }
    }
    #[inline]
    fn flag_1(&self) -> *mut Cacheline {
        unsafe { self.state.add(2) }
    }
    #[inline]
    fn my_idx(&self) -> usize {
        // On inner node locks we need to determine the idx based on the previous lock position
        // If we came here from the left side we need to lock the left side, same goes for the right side
        if self.prev_index != 0 {
            self.prev_index % 2
        } else {
            // machine_id is > 0
            // On leaf locks this is correct
            ((PeerID::whoami().machine_id - 1) % 2) as usize
        }
    }

    fn my_flag(&self) -> *mut Cacheline {
        match self.my_idx() {
            0 => self.flag_0(),
            _ => self.flag_1(),
        }
    }
    fn other_flag(&self) -> *mut Cacheline {
        match self.my_idx() {
            0 => self.flag_1(),
            _ => self.flag_0(),
        }
    }

    fn is_my_flag(&self) -> bool {
        let cl = cxl_read_cacheline_sync(PetersonLightLock::my_flag(&self));
        let i = PeerID::from_bytes([cl.d[6], cl.d[7]]);
        i.eq(&PeerID::whoami())
    }

    /// Sets the shared state to 0
    fn clear(&self) {
        cl_set_zero_sync(self.turn());
        cl_set_zero_sync(self.flag_0());
        cl_set_zero_sync(self.flag_1());
    }

    /// Sets the PeerID of the given Flag. Used to determine correctness when unlocking the lock again.
    pub fn set_peerid_for_flag(&self, flag: usize, id: PeerID) {
        let f = match flag {
            0 => self.flag_0(),
            _ => self.flag_1(),
        };
        let b = id.to_bytes();
        cxl_write_sync!((f, 6, b[0]), (f, 7, b[1]));
    }

    pub fn print_state(&self) {
        println!("[{:#}] PetersonLightLock", cl_to_offset(self.state));
        Cacheline::print_hex(self.turn());
        Cacheline::print_hex(self.flag_0());
        Cacheline::print_hex(self.flag_1());
    }
}

impl CXLSharedState for PetersonLightLock {
    /// Always requires 3 Cachelines regardless of its config
    fn required_cxl_shared_state_cachelines_static() -> usize {
        3
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        PetersonLightLock::required_cxl_shared_state_cachelines_static()
    }
}

impl CXLMutex for PetersonLightLock {
    fn init(base_ptr: *mut Cacheline) -> Result<Self, Box<dyn std::error::Error>> {
        let l = PetersonLightLock {
            prev_index: 0,
            state: base_ptr,
        };
        l.clear();
        trace!("[{:}] init()", cl_to_offset(l.state));
        Ok(l)
    }
    fn lock(&self) {
        trace!(
            "[{:}] [{:?}] >> lock(F{:?})",
            cl_to_offset(self.state),
            PeerID::whoami(),
            self.my_idx()
        );

        let state = cxl_read_cacheline_sync(self.my_flag());
        if state.d[0] == LOCKED {
            panic!("lock already locked?");
        }

        // if we are on a leaf node then the my_idx is correct
        // If we are not on a leaf the flag depends on the previous node position

        let other_id: u64 = self.my_idx() as u64 ^ 1;

        cxl_write_sync!((self.my_flag(), 1), (self.turn(), other_id));

        let mut counter = 0;
        while cxl_read_cacheline_sync(self.other_flag()).d[0] == LOCKED
            && cxl_read_cacheline_sync(self.turn()).d[0] == other_id
        {
            counter += 1;
        }
        self.set_peerid_for_flag(self.my_idx(), PeerID::whoami());

        trace!(
            "[{:}] [{:?}] >!  got lock after {}",
            cl_to_offset(self.state),
            PeerID::whoami(),
            counter
        );
    }
    fn unlock(&self) {
        trace!(
            "[{:}] [{:?}] !< unlock(F{:?})",
            cl_to_offset(self.state),
            PeerID::whoami(),
            self.my_idx()
        );

        if !self.is_my_flag() {
            panic!("unlock on flag with wrong PeerID");
        }

        cxl_write_sync!((self.my_flag()=>[(0, UNLOCKED),(6,0),(7,0)]));
    }
}

/// All state is stored on CXL so its safe to send pointer around as long
/// as we dont remove the lock from the shared memory.
unsafe impl Send for PetersonLightLock {}
unsafe impl Sync for PetersonLightLock {}

impl TreesLock for PetersonLightLock {
    fn lock(&self) {
        CXLMutex::lock(self)
    }
    fn unlock(&self) {
        CXLMutex::unlock(self)
    }
}

static VALID_HEADER_MARKER: u64 = 0xABCD_1234;

// https://metafunctor.com/post/2012-03-05-tournament-lock/tournament_lock/
// TODO maybe just make this a thin wrapper around *mut Cacheline?
#[derive(Copy, Clone, Debug)]
pub struct TournamentPetersonLock {
    /// number of participants in the tournament
    pub hosts: usize,
    /// Pointer to the first entry of the list of Peterson Locks
    /// that has "threads" entries.
    pub state: *mut Cacheline,
}

impl CXLSharedState for TournamentPetersonLock {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        // Header + number of nodes in binary tree based on number of hosts
        1 + ((self.hosts + (self.hosts / 2))
            * PetersonLightLock::required_cxl_shared_state_cachelines_static())
    }
}

impl TournamentPetersonLock {
    /// Returns amount of cachelines required to create this struct for `hosts`
    pub fn calc_size(hosts: usize) -> usize {
        1 + ((hosts + (hosts / 2))
            * PetersonLightLock::required_cxl_shared_state_cachelines_static())
    }

    pub fn print_state(&self) {
        for i in 0..self.hosts {
            let p = PetersonLightLock::from_ptr(unsafe { self.state.add(i * 3) }, 0);
            p.print_state();
        }
    }

    pub fn from_cl(cl: *mut Cacheline) -> Self {
        let state = cxl_read_cacheline_sync(cl);
        if state.d[0] != VALID_HEADER_MARKER {
            panic!("TournamentPetersonLock::from_cl Invalid header info");
        }
        TournamentPetersonLock {
            hosts: state.d[1] as usize,
            state: unsafe { cl.add(1) },
        }
    }

    /// `base` is the start of the CXL memory region where this lock will be placed.
    /// `hosts` indicates how many concurrent processes shall be supported.
    pub fn init(base: *mut Cacheline, mut hosts: usize) -> Self {
        hosts = 4;
        let t = TournamentPetersonLock {
            hosts,
            state: unsafe { base.add(1) },
        };
        trace!("[{:}] init(hosts: {hosts})", cl_to_offset(base));
        t.init_locks(1, hosts / 2, hosts / 2);
        cxl_write_sync!((base, 0, VALID_HEADER_MARKER), (base, 1, hosts)); // Mark header as correctly initialized
        t
    }

    fn is_leaf_index(&self, index: usize) -> bool {
        index >= self.hosts / 2
    }

    fn init_locks(&self, index: usize, less_than: usize, mut size: usize) {
        if index < self.hosts {
            trace!(
                "[{:}] init_locks(index: {index}, lt:{less_than}, size:{size}) -> is_leaf_index:{}",
                cl_to_offset(self.state),
                self.is_leaf_index(index)
            );
            // init Peterson lock at specified node
            let l = PetersonLightLock::init(unsafe { self.state.add(3 * index) }).unwrap();
            // Set intended PeerIDs for flags of leaf nodes
            if self.is_leaf_index(index) {
                l.set_peerid_for_flag(0, PeerID::from_machine_id((less_than) as u16));
                l.set_peerid_for_flag(1, PeerID::from_machine_id((less_than + 1) as u16));
            }

            // init the left and right subtrees of this node
            size /= 2;
            self.init_locks(
                TournamentPetersonLock::get_child_left(index),
                less_than - size,
                size,
            );
            self.init_locks(
                TournamentPetersonLock::get_child_right(index),
                less_than + size,
                size,
            );
        }
    }

    fn lock_specific(&self, index: usize, prev_index: usize) {
        if index != 0 {
            let p = PetersonLightLock::from_ptr(unsafe { self.state.add(index * 3) }, prev_index);
            TreesLock::lock(&p);
        }
    }

    fn unlock_specific(&self, index: usize, prev_index: usize) {
        if index != 0 {
            self.unlock_specific(index / 2, index);

            let p = PetersonLightLock::from_ptr(unsafe { self.state.add(index * 3) }, prev_index);
            TreesLock::unlock(&p);
            // post-order: unlock after recursive call
            // to unlock from root down to leaf
        }
    }

    fn get_leaf_lock(&self) -> usize {
        return (self.hosts + (PeerID::whoami().machine_id - 1) as usize) / 2;
    }
    fn get_child_left(index: usize) -> usize {
        index * 2
    }
    fn get_child_right(index: usize) -> usize {
        index * 2 + 1
    }
}

impl TreesLock for TournamentPetersonLock {
    fn lock(&self) {
        // start at the leaf node lock for current thread
        let mut index = self.get_leaf_lock();

        // root is index 1, so exit the while loop when index 0 (index of
        // unitialized node lock) is reached.
        let mut prev_index = 0;
        while index != 0 {
            self.lock_specific(index, prev_index);
            prev_index = index;
            index /= 2;
        }
    }
    fn unlock(&self) {
        self.unlock_specific(self.get_leaf_lock(), 0);
    }
}

unsafe impl Send for TournamentPetersonLock {}
unsafe impl Sync for TournamentPetersonLock {}

//##########################
//  Tests
//#########################

#[cfg(test)]
mod test_nhost {
    use crate::l0_api::cxl_mutex::TournamentPetersonLock;
    use crate::{
        cxl_write_sync,
        host,
        l0_api::{
            cxl_primitives::{Cacheline, cl_set_sync, cxl_read_cacheline_sync},
        },
        utils::open_test_cxl_dev,
    };
    use llfree::TreesLock;
    use std::thread;

    #[test]
    fn tournament_peterson() {
        let (mem, _) = open_test_cxl_dev();

        let barrier = mem as usize;
        cxl_write_sync!((barrier as *mut Cacheline, 0));

        let cl_locks_header = unsafe { mem.add(1) };
        let cl_locks_start = unsafe { mem.add(2) };
        // TODO only correct for hosts == 4
        for i in 0..10 {
            cl_set_sync(unsafe { cl_locks_start.add(3 * i) }, 0x10101);
            cl_set_sync(unsafe { cl_locks_start.add(3 * i + 1) }, 0x10101);
            cl_set_sync(unsafe { cl_locks_start.add(3 * i + 2) }, 0x10101);
        }

        let lock_slots = 8;
        let tpl = TournamentPetersonLock::init(cl_locks_header, lock_slots);
        assert!(cxl_read_cacheline_sync(cl_locks_header).d[0] == lock_slots as u64);
        println!("<<+-+>>");

        let mut threads = vec![];
        let machine_ids: Vec<usize> = (1..lock_slots + 1).collect();
        for i in machine_ids {
            threads.push(thread::spawn(move || {
                host::set_machine_id(i as u16);

                tpl.lock();

                let v = cxl_read_cacheline_sync(barrier as *mut Cacheline).d[0];
                cxl_write_sync!((barrier as *mut Cacheline, v + 1));

                tpl.print_state();

                tpl.unlock();

                tpl.lock();

                let v = cxl_read_cacheline_sync(barrier as *mut Cacheline).d[0];
                cxl_write_sync!((barrier as *mut Cacheline, v + 1));

                tpl.print_state();

                tpl.unlock();

                println!("<<+{i}+>>");
            }));
        }

        for t in threads {
            t.join().unwrap();
        }

        tpl.print_state();

        assert!(cxl_read_cacheline_sync(barrier as *mut Cacheline).d[0] == (lock_slots * 2) as u64);
    }
}
