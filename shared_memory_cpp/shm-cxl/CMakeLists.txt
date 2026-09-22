cmake_minimum_required(VERSION 3.24)

project(shm-cxl
    VERSION 0.1.0
    DESCRIPTION "C++ wrapper for CXL shared memory primitives"
    LANGUAGES CXX
)

include(GNUInstallDirs)
include(CMakePackageConfigHelpers)

add_library(shm-cxl
    src/shm-cxl.cpp
)

add_library(shm-cxl::shm-cxl ALIAS shm-cxl)

target_compile_features(shm-cxl
    PUBLIC
        cxx_std_20
)

target_include_directories(shm-cxl
    PUBLIC
        $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
        $<INSTALL_INTERFACE:${CMAKE_INSTALL_INCLUDEDIR}>
)

# Rust-generated C API
target_include_directories(shm-cxl
    PRIVATE
        ${CMAKE_CURRENT_SOURCE_DIR}/../../shared_memory_rs/shm-cxl/include
)

# ---------------------------------------------------------------------------
# Installation
# ---------------------------------------------------------------------------

install(
    TARGETS shm-cxl
    EXPORT shmCxlTargets
    LIBRARY DESTINATION ${CMAKE_INSTALL_LIBDIR}
    ARCHIVE DESTINATION ${CMAKE_INSTALL_LIBDIR}
    RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR}
)

install(
    DIRECTORY include/
    DESTINATION ${CMAKE_INSTALL_INCLUDEDIR}
)

install(
    EXPORT shmCxlTargets
    FILE shmCxlTargets.cmake
    NAMESPACE shm-cxl::
    DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/shm-cxl
)

write_basic_package_version_file(
    ${CMAKE_CURRENT_BINARY_DIR}/shm-cxlConfigVersion.cmake
    VERSION ${PROJECT_VERSION}
    COMPATIBILITY SameMajorVersion
)

configure_package_config_file(
    ${CMAKE_CURRENT_SOURCE_DIR}/cmake/shm-cxlConfig.cmake.in
    ${CMAKE_CURRENT_BINARY_DIR}/shm-cxlConfig.cmake
    INSTALL_DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/shm-cxl
)

install(
    FILES
        ${CMAKE_CURRENT_BINARY_DIR}/shm-cxlConfig.cmake
        ${CMAKE_CURRENT_BINARY_DIR}/shm-cxlConfigVersion.cmake
    DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/shm-cxl
)
