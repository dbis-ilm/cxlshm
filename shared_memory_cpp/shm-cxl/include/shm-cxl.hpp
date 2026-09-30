// shm-cxl.hpp

#pragma once

#include <cstdint>
#include <shm_cxl.h>

class CXLSharedSegment {
public:
    CXLSharedSegment();
    ~CXLSharedSegment();

    uint16_t id();
    bool is_leader();
    uintptr_t num_hosts();
    Cacheline *next_free_cl();
    void barrier_all();

    // Offset conversion
    SegmentOffset to_offset(Cacheline *);
    Cacheline *to_ptr(SegmentOffset);

    // Bump Allocator
    void bump_alloc_create(Cacheline *, uint64_t);
    void bump_alloc_attach(Cacheline *);
    Cacheline *bump_alloc(uint64_t);
    void bump_alloc_reset();

    // IPC
    void broadast_cacheline(Cacheline*);
    Cacheline recv_cacheline();

private:
    CXLSharedSegmentHandle* handle_ = NULL;
    CXLMemAllocBumpHandle* bump_handle_ = NULL;
};
