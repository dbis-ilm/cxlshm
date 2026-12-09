use crate::core::Cacheline;
use crate::cxl::Ctx;
use crate::utils::current_cpu;
use llfree::{
    Class, Classing, FRAME_SIZE, HUGE_FRAMES, HUGE_ORDER, Init, LLFree, MetaData, Request,
    Uncached, util::alloc_buf,
};

pub fn initialize(
    start: *mut Cacheline,
    remaining_space: usize,
    ctx: &Ctx,
) -> (LLFree<'static>, *mut Cacheline) {
    let cores = std::thread::available_parallelism().unwrap().get();
    let (classing, _request) = Classing::simple(cores);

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

    let meta = MetaData {
        local: alloc_buf(ms.local),
        remote: unsafe {
            Uncached::from_ref(std::slice::from_raw_parts(remote_start.cast(), ms.remote))
        },
    };

    ctx.total_alloc_mem
        .set(frames as u64 * FRAME_SIZE as u64)
        .expect("ctx.total_alloc_mem should not be set already");

    (
        LLFree::new(hosts, ctx.idx(), frames, Init::FreeAll, &classing, meta).unwrap(),
        memory_start,
    )
}

pub fn from_cl(start: *mut Cacheline, ctx: &Ctx) -> (LLFree<'static>, *mut Cacheline) {
    let cores = std::thread::available_parallelism().unwrap().get();
    let (classing, _request) = Classing::simple(cores);

    let remaining_space = (ctx.config.size / 64)
            .saturating_sub(ctx.cl_to_offset(start) as usize);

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

    let meta = MetaData {
        local: alloc_buf(ms.local),
        remote: unsafe {
            Uncached::from_ref(std::slice::from_raw_parts(remote_start.cast(), ms.remote))
        },
    };

    ctx.total_alloc_mem
        .set(frames as u64 * FRAME_SIZE as u64)
        .expect("ctx.total_alloc_mem should not be set already");

    (
        LLFree::new(hosts, ctx.idx(), frames, Init::Skip, &classing, meta).unwrap(),
        memory_start,
    )
}

pub fn request(cacheline_count: usize) -> Request {
    let cores = std::thread::available_parallelism().unwrap().get();
    let core: usize = current_cpu();
    let frames = (cacheline_count * size_of::<Cacheline>()).div_ceil(FRAME_SIZE);
    let order = frames.next_power_of_two().ilog2() as usize;
    Request::new(
        order,
        Class((order >= HUGE_ORDER) as _),
        Some(core % cores),
        core % cores,
    )
}
