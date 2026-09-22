// shm-cxl.cpp

#include <shm-cxl.hpp>

CXLSharedSegment::CXLSharedSegment() {
    auto dev = open_cxl_daxdev_default();
    handle_ = cxl_shared_segment_create(dev.ptr, dev.size);
}

CXLSharedSegment::~CXLSharedSegment() {
    //cxl_shared_segment_destroy(handle_);
}
