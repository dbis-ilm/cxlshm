// shm-cxl.cpp

#include <shm-cxl.hpp>

CXLSharedSegment::CXLSharedSegment() {
    auto dev = open_cxl_daxdev_default();
    handle_ = cxl_shared_segment_create(dev.ptr, dev.size);
}

CXLSharedSegment::~CXLSharedSegment() {
    cxl_shared_segment_destroy(handle_);
}

uint16_t CXLSharedSegment::id(){
    return cxl_shared_segment_id(handle_);
}
bool CXLSharedSegment::is_leader(){
    return cxl_shared_segment_is_leader(handle_);
}
uintptr_t CXLSharedSegment::num_hosts(){
    return cxl_shared_segment_num_hosts(handle_);
}
Cacheline *CXLSharedSegment::next_free_cl(){
    return cxl_shared_segment_next_free_cl(handle_);
}
void CXLSharedSegment::barrier_all(){
    cxl_shared_segment_barrier_all(handle_);
}
