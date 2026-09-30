cmake_minimum_required(VERSION 3.20)

project(CXLNativeArrow LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

set(ARROW_IPC ON CACHE BOOL "" FORCE)
set(ARROW_BUILD_STATIC ON CACHE BOOL "" FORCE)

set(ARROW_MIMALLOC OFF CACHE BOOL "" FORCE)
set(ARROW_BUILD_SHARED OFF CACHE BOOL "" FORCE)
set(ARROW_COMPUTE OFF CACHE BOOL "" FORCE)
set(ARROW_CSV OFF CACHE BOOL "" FORCE)
set(ARROW_DATASET OFF CACHE BOOL "" FORCE)
set(ARROW_FILESYSTEM OFF CACHE BOOL "" FORCE)
set(ARROW_JSON OFF CACHE BOOL "" FORCE)
set(ARROW_PARQUET OFF CACHE BOOL "" FORCE)
set(ARROW_WITH_RE2 OFF CACHE BOOL "" FORCE)
set(ARROW_WITH_UTF8PROC OFF CACHE BOOL "" FORCE)
set(ARROW_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(ARROW_BUILD_BENCHMARKS OFF CACHE BOOL "" FORCE)
set(ARROW_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(ARROW_SIMD_LEVEL "NONE" CACHE STRING "" FORCE)
set(ARROW_DEPENDENCY_SOURCE "BUNDLED" CACHE STRING "" FORCE)

include(FetchContent)

add_subdirectory(
    "${CMAKE_CURRENT_SOURCE_DIR}/../../shm-cxl"
    "${CMAKE_CURRENT_BINARY_DIR}/shm-cxl"
)

# # ------
#  Arrow
# # ------

FetchContent_Declare(arrow_cpp
  GIT_REPOSITORY https://github.com/apache/arrow.git
  GIT_TAG apache-arrow-25.0.1
  GIT_SHALLOW TRUE SOURCE_SUBDIR cpp
)
FetchContent_MakeAvailable(arrow_cpp)

# # ------

add_executable(${PROJECT_NAME}
    src/main.cpp
)

# this is needed for some reason...
get_target_property(ARROW_INCLUDES arrow_static INCLUDE_DIRECTORIES)
target_include_directories(${PROJECT_NAME} PRIVATE
  "${ARROW_INCLUDES}"
  "${CMAKE_CURRENT_SOURCE_DIR}/include"
)

target_link_libraries(${PROJECT_NAME}
  PRIVATE
    shm-cxl::shm-cxl
    arrow_static
)
