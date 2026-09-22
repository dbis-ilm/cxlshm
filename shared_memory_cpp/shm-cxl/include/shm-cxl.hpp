// shm-cxl.hpp

#pragma once

#include <shm_cxl.h>

class CXLSharedSegment {
public:
    CXLSharedSegment();
    ~CXLSharedSegment();

private:
    CXLSharedSegmentHandle* handle_;
};
