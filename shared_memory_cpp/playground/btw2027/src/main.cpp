#include <iostream>

#include <shm-cxl.hpp>

int main() {

    std::cout << "Testing" << std::endl;

    auto daxdev = open_cxl_daxdev_default();
    auto cxl_segment = cxl_shared_segment_create(daxdev.ptr, daxdev.size);

    return 0;
}
