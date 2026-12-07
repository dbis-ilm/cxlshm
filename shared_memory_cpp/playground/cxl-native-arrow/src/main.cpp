#include <cstdio>
#include <cstdlib>




int main(int argc, char **argv) {

    auto main_fn;
    
    //determine function pointer

    // determine local vs CXL mode
    const char *v = std::getenv("CXL_SHM_USE_LOCAL_DRAM");
    const CXLDev dev = v != nullptr ? open_host_memory_as_daxdev(options)
                                    : open_cxl_daxdev();


}
