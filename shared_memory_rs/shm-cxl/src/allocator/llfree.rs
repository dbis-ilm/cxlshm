use llfree::{
    Class, FRAME_SIZE, HUGE_FRAMES, HUGE_ORDER, Init, LLFree, Request, Uncached, util::alloc_buf,
};

use crate::core::Cacheline;
use crate::cxl::Ctx;

pub fn initialize(
    ctx: &Ctx,
    start: *mut Cacheline,
    remaining_space: usize,
    attach: bool,
) -> (LLFree<'static>, *mut Cacheline) {
    let cores = std::thread::available_parallelism().unwrap().get();
    let (classing, _request) = llfree::Classing::simple(cores);

    let hosts = ctx.num_hosts();
    // Reserve metadata for an upper bound before accounting for alignment padding.
    let ms = LLFree::metadata_size(
        hosts,
        remaining_space * size_of::<Cacheline>() / FRAME_SIZE,
        &classing,
    );
    assert!(ms.remote <= remaining_space, "LLFree metadata does not fit");

    let remote_start = start;
    let remote_end = unsafe { start.add(ms.remote) };
    let padding = remote_end.align_offset(FRAME_SIZE * HUGE_FRAMES);
    let data_space = remaining_space
        .checked_sub(ms.remote)
        .and_then(|space| space.checked_sub(padding))
        .expect("LLFree metadata and alignment padding do not fit");
    let frames = data_space * size_of::<Cacheline>() / FRAME_SIZE;
    assert!(frames > 0, "LLFree has no space for frames");
    let memory_start = unsafe { remote_end.add(padding) };

    let meta = llfree::MetaData {
        local: alloc_buf(ms.local),
        remote: unsafe {
            Uncached::from_ref(std::slice::from_raw_parts(remote_start.cast(), ms.remote))
        },
    };

    (
        llfree::LLFree::new(
            hosts,
            ctx.idx(),
            frames,
            if attach { Init::Skip } else { Init::FreeAll },
            &classing,
            meta,
        )
        .unwrap(),
        memory_start,
    )
}

pub fn request(cacheline_count: usize) -> Request {
    let cores = std::thread::available_parallelism().unwrap().get();
    let core: usize = unsafe { libc::sched_getcpu().try_into().unwrap_or(0) };
    let frames = cacheline_count * size_of::<Cacheline>() / FRAME_SIZE;
    let order = frames.ilog2() as usize;
    Request::new(
        order,
        Class((order >= HUGE_ORDER) as _),
        Some(core % cores),
        core % cores,
    )
}
