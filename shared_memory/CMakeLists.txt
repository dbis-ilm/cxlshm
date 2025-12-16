
cmake_minimum_required(VERSION 3.15)

# Project name and language
project(shared_memory LANGUAGES C CXX)

# Enforce C23
set(CMAKE_C_STANDARD 23)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

include(FetchContent)

# --- Configuration ---


set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -Wall -Wextra -std=c23 -fPIC -pthread")

# Compile options
option(ENABLE_TESTING "Enable building of tests" ON)
option(ENABLE_BENCH "Enable building of benchmarks" ON)
# ON -> assert statements do nothing
option(NDEBUG "Disable assert statements" OFF) # This is ON by default when using "Release"
# ON -> emits logs directly from the library
option(ENABLE_LOGS "Enable log emit from within the library" ON)
# ON -> enable tracy instrumentation
option(TRACY_ENABLE "Enable Tracy integration" ON)
# ON -> disables all mprotect calls
option(DISABLE_MPROTECT "Disables mprotect calls" OFF)


# --- Directories ---


set(SRC_DIR src)
set(INCLUDE_DIR include)
set(TEST_DIR tests)
set(BENCH_DIR bench)


# --- Third party ---


set(TRACY_NO_EXIT ON) #Used to keep connection open until client connects (does not work on MacOS)
FetchContent_Declare(
    tracy
    GIT_REPOSITORY https://github.com/wolfpld/tracy
    GIT_TAG master
    GIT_SHALLOW TRUE
    GIT_PROGRESS TRUE
)
FetchContent_MakeAvailable(tracy)


# --- Library Definition ---


include_directories(${INCLUDE_DIR})
include_directories(PUBLIC TracyClient)
include_directories(${SRC_DIR})

file(GLOB LIBRARY_SRCS CONFIGURE_DEPENDS "${SRC_DIR}/*.c")

add_library(${PROJECT_NAME} SHARED ${LIBRARY_SRCS})

# Link TracyClient properly
target_link_libraries(${PROJECT_NAME}
    PUBLIC TracyClient
)

# Include directories
target_include_directories(${PROJECT_NAME}
    PUBLIC
    ${INCLUDE_DIR}
    ${tracy_SOURCE_DIR}/public/tracy
    PRIVATE
    ${SRC_DIR}
)

# Enable Tracy
target_compile_definitions(${PROJECT_NAME}
    PRIVATE
    #$<$<BOOL:${ENABLE_TRACY}>:TRACY_ENABLE
    #$<$<BOOL:${ENABLE_LOGS}>:
    #ENABLE_LOGS
    #$<$<BOOL:${NDEBUG}>:NDEBUG
    #$<$<BOOL:${DISABLE_MPROTECT}>:DISABLE_MPROTECT
    NDEBUG
    DISABLE_MPROTECT
)

# Make sure C++ linking works (Tracy is C++)
set_target_properties(${PROJECT_NAME} PROPERTIES LINKER_LANGUAGE CXX)


# --- Tests ---


if(ENABLE_TESTING)
    enable_testing()
    message(STATUS "Building tests...")

    file(GLOB_RECURSE BENCH_SRCS CONFIGURE_DEPENDS "${TEST_DIR}/*.c")

    foreach(BENCH_SRC ${BENCH_SRCS})
        message(${BENCH_SRC})

        get_filename_component(TEST_NAME ${BENCH_SRC} NAME_WE)

        add_executable(${TEST_NAME} ${BENCH_SRC})
        target_compile_options(${TEST_NAME} PRIVATE $<$<CONFIG:Debug>:-g> $<$<CONFIG:Release>:NDEBUG>)
        target_link_libraries(${TEST_NAME} ${PROJECT_NAME})
        add_test(NAME ${TEST_NAME} COMMAND ${TEST_NAME})
    endforeach()
endif()


# --- Benches ---


if(ENABLE_BENCH)
    enable_testing()
    message(STATUS "Building benches...")

    file(GLOB_RECURSE BENCH_SRCS CONFIGURE_DEPENDS "${BENCH_DIR}/*.c*")

    foreach(BENCH_SRC ${BENCH_SRCS})
        message(${BENCH_SRC})

        get_filename_component(BENCH_NAME ${BENCH_SRC} NAME_WE)

        add_executable(${BENCH_NAME} ${BENCH_SRC})
        target_compile_options(${BENCH_NAME} PRIVATE $<$<CONFIG:Debug>:-g> $<$<CONFIG:Release>:NDEBUG>)
        target_link_libraries(${BENCH_NAME} ${PROJECT_NAME})

        # This is not the correct func...
        add_test(NAME ${BENCH_NAME} COMMAND ${BENCH_NAME})
    endforeach()
endif()
