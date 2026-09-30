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
    ShmOffset to_offset(Cacheline *);
    Cacheline *to_ptr(ShmOffset);

    // Bump Allocator
    void bump_alloc_create(Cacheline *, uintptr_t);
    void bump_alloc_attach(Cacheline *);
    void *bump_alloc(uintptr_t);
    void bump_alloc_reset();

private:
    CXLSharedSegmentHandle* handle_ = NULL;
    CXLMemAllocBumpHandle* bump_handle_ = NULL;
};
