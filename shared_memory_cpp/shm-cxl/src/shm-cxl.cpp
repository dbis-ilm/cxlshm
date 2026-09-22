// shm-cxl.cpp

#include <shm-cxl.hpp>

CXLSharedSegment::CXLSharedSegment() {
    handle_ = cxl_shared_segment_create();
}

CXLSharedSegment::~CXLSharedSegment() {
    cxl_shared_segment_destroy(handle_);
}
