cmake_minimum_required(VERSION 3.20)

project(btw2027 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_subdirectory(
    "${CMAKE_CURRENT_SOURCE_DIR}/../../shm-cxl"
    "${CMAKE_CURRENT_BINARY_DIR}/shm-cxl"
)

add_executable(btw2027
    src/main.cpp
)

target_link_libraries(btw2027
    PRIVATE
        shm-cxl::shm-cxl
)
