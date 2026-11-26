cmake_minimum_required(VERSION 3.10)
project(shm_cxl_cpp CXX)

include(FetchContent)

# Set compiler flags
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -march=native -g -O3")

# Define the executable
add_executable(shm_cxl_cpp src/main.cpp)
target_include_directories(shm_cxl_cpp PRIVATE include)

# perf-cpp integration
FetchContent_Declare(perf_cpp
  GIT_REPOSITORY https://github.com/jmuehlig/perf-cpp.git
  GIT_TAG v1.1.1
  GIT_SHALLOW TRUE
)
set(GEN_PROCESSOR_EVENTS ON CACHE BOOL "" FORCE)
FetchContent_MakeAvailable(perf_cpp)
target_link_libraries(shm_cxl_cpp perf-cpp)
