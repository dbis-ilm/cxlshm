cmake_minimum_required(VERSION 3.20)

project(CXLNativeArrow LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
  set_property(CACHE CMAKE_BUILD_TYPE PROPERTY STRINGS
    Debug Release RelWithDebInfo MinSizeRel)
endif()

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

find_package(MPI QUIET COMPONENTS CXX)

add_subdirectory(
    "${CMAKE_CURRENT_SOURCE_DIR}/../../shm-cxl"
    "${CMAKE_CURRENT_BINARY_DIR}/shm-cxl"
)

# # ------
#  Arrow
# # ------

FetchContent_Declare(arrow_cpp
  GIT_REPOSITORY https://github.com/apache/arrow.git
  GIT_TAG apache-arrow-26.0.1
  GIT_SHALLOW TRUE SOURCE_SUBDIR cpp
)
FetchContent_MakeAvailable(arrow_cpp)

# # ------
#  Perf-cpp
# # ------

if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
  set(ENABLE_CLANG_TIDY OFF CACHE BOOL "" FORCE)
  FetchContent_Declare(perf_cpp
    GIT_REPOSITORY https://github.com/jmuehlig/perf-cpp.git
    GIT_TAG v1.1.1
    GIT_SHALLOW TRUE
  )
  FetchContent_MakeAvailable(perf_cpp)
  #foreach(t db-cxl db-mpi)
  #  target_link_libraries(${t} PRIVATE perf-cpp)
  #  target_compile_definitions(${t} PRIVATE POC_WITH_PERFCPP)
  #endforeach()
else()
  message(STATUS "perf-cpp disabled due to not on linux")
endif()

# # ------
# # ------

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/bin)

# this is needed for some reason...
get_target_property(ARROW_INCLUDES arrow_static INCLUDE_DIRECTORIES)
function(poc_common_includes target)
  target_include_directories(${target} PRIVATE
    "${ARROW_INCLUDES}"
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
  )
endfunction()

#  ------------
# Base PoC
#  ------------

add_executable(${PROJECT_NAME} src/main.cpp)
poc_common_includes(${PROJECT_NAME})
target_link_libraries(${PROJECT_NAME} PRIVATE shm-cxl::shm-cxl arrow_static)

# --------------------
# DB Query Engine PoC
# --------------------

# CXL Variant
add_executable(${PROJECT_NAME}-db-cxl src/main_cxl.cpp)
poc_common_includes(${PROJECT_NAME}-db-cxl)
target_link_libraries(${PROJECT_NAME}-db-cxl PRIVATE
  shm-cxl::shm-cxl
  arrow_static
)

# MPI variant
if(MPI_FOUND)
  add_executable(${PROJECT_NAME}-db-mpi src/main_mpi.cpp)
  poc_common_includes(${PROJECT_NAME}-db-mpi)
  target_link_libraries(${PROJECT_NAME}-db-mpi PRIVATE
    arrow_static
    MPI::MPI_CXX
  )
else()
  message(WARNING "MPI not found")
endif()


# --------------------
# DB DeltaStore PoC
# --------------------

add_executable(${PROJECT_NAME}-db-ds src/deltastore/main.cpp)
poc_common_includes(${PROJECT_NAME}-db-ds)
target_link_libraries(${PROJECT_NAME}-db-ds PRIVATE
  shm-cxl::shm-cxl
  arrow_static
)
