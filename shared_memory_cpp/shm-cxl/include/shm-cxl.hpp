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

private:
    CXLSharedSegmentHandle* handle_;
};
