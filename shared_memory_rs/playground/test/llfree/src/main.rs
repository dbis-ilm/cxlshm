use core::slice;
use shm_cxl::core::isa;
use shm_cxl::create_shared_memory_segment;
use shm_cxl::cxl_obj::CXLConstantSizedObject;
use shm_cxl::cxl_shm::SharedMemSegmentOptions;
use shm_cxl::llfree::{
    self, Alloc, CacheLine, FRAME_SIZE, FrameId, HUGE_FRAMES, Init, LLFree, Uncached,
    util::alloc_buf,
};
use std::ops::Div;

use log::{debug, info};

fn main() {
    let (dev, size) = shm_cxl::utils::open_test_cxl_dev();
    let options = SharedMemSegmentOptions::default()
        .with_hosts(2)
        .with_size(size);
    let segment = create_shared_memory_segment(dev, options);

    debug!("CXL Range {:?} - {:?}", segment.base_cl, unsafe {
        segment.base_cl.byte_add(size)
    });

    let next_cl = segment.next_cl();
    debug!("Expecting next_cl at {next_cl:p}");
    let next_huge = unsafe { next_cl.add(next_cl.align_offset(FRAME_SIZE * HUGE_FRAMES)) };
    debug!("Expecting next_huge at {next_huge:p}");

    let offset = unsafe { next_huge.byte_offset_from(segment.base_cl) };
    let frames = (size - offset as usize) / FRAME_SIZE - 1;
    debug!("Remaining frames: {frames}");
    debug!("End {:?}", unsafe {
        next_huge.byte_add(frames * FRAME_SIZE)
    });
    let a = unsafe { next_huge.byte_add(frames * FRAME_SIZE) as usize };
    let b = unsafe { segment.base_cl.byte_add(size) as usize };
    assert!(a <= b, "{a:x?} <= {b:x?}");

    // Buffer for comparing frames
    let frame_buffer_frames = (frames * size_of::<FrameId>()).div_ceil(FRAME_SIZE);
    let frames = frames - frame_buffer_frames;
    let frame_buffer = unsafe {
        slice::from_raw_parts_mut(
            next_huge
                .byte_add(frame_buffer_frames * FRAME_SIZE)
                .cast::<FrameId>(),
            frames,
        )
    };

    // Init llfree
    let cores = 1; // core/thread id
    let (classing, request) = llfree::Classing::simple(cores);

    let hosts = segment.num_hosts();
    let ms = LLFree::metadata_size(hosts, frames, &classing);

    let frames = frames - ms.remote.div_ceil(FRAME_SIZE.div(64));
    debug!("Remaining frames after metadata: {frames}");
    let ms = LLFree::metadata_size(hosts, frames, &classing);
    debug!("ms size {ms:?}");

    let remote_start = unsafe { next_huge.byte_add(frames * FRAME_SIZE) };
    assert!(remote_start.is_aligned(), "meta buffer not aligned");

    debug!("remote_start {remote_start:p} (next_huge {next_huge:p}");

    assert!(
        unsafe { remote_start.add(ms.remote) } <= unsafe { segment.base_cl.byte_add(size) },
        "buffer overflow"
    );

    let meta = llfree::MetaData {
        local: alloc_buf(ms.local),
        remote: unsafe {
            Uncached::from_ref(slice::from_raw_parts(remote_start.cast(), ms.remote))
        },
    };

    let alloc = if segment.is_leader() {
        let alloc = llfree::LLFree::new(
            hosts,
            segment.id() as usize - 1,
            frames,
            Init::FreeAll,
            &classing,
            meta,
        );
        segment.barrier_all();
        alloc
    } else {
        segment.barrier_all();
        llfree::LLFree::new(
            hosts,
            segment.id() as usize - 1,
            frames,
            Init::Skip,
            &classing,
            meta,
        )
    }
    .unwrap();

    let mut leader_buffer = Vec::new();
    if segment.is_leader() {
        for _ in 0..frames / 4 {
            leader_buffer.push(alloc.get(None, request(0, 0)).unwrap().0);
        }

        segment.barrier_all();
    } else {
        for frame in &mut frame_buffer[..frames / 4] {
            *frame = alloc.get(None, request(0, 0)).unwrap().0;
        }

        // Flush out frame_buffer
        isa::range_flush(
            frame_buffer.as_ptr().cast(),
            frame_buffer.len() / (CacheLine::SIZE / size_of::<FrameId>()),
        );

        segment.barrier_all();
    }

    if segment.is_leader() {
        // Invalidate frame_buffer
        isa::range_invalidate(
            frame_buffer.as_ptr().cast(),
            frame_buffer.len() / (CacheLine::SIZE / size_of::<FrameId>()),
        );

        leader_buffer.extend_from_slice(&frame_buffer[..frames / 4]);
        leader_buffer.sort();

        for [a, b] in leader_buffer.array_windows::<2>() {
            assert_ne!(a, b);
        }

        info!("freeing all on leader");
        for frame in leader_buffer {
            alloc.put(frame, request(0, 0)).unwrap();
        }
    }

    info!("{alloc:#?}");

    alloc.drain();
    segment.barrier_all();
    alloc.validate();

    info!("finished {}", segment.is_leader());
}
