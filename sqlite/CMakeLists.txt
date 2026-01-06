cmake_minimum_required(VERSION 3.15)
project(sqlite_udf)

# The shared memory library
add_subdirectory(../shared_memory shared_memory_build)

# Now build the SQLite tests
message(STATUS "Building sqlite tests...")

file(GLOB SQLITE_TEST_SRCS "src/test_*.c")

foreach(TEST_SRC ${SQLITE_TEST_SRCS})
    message(${TEST_SRC})

    get_filename_component(TEST_NAME ${TEST_SRC} NAME_WE)

    add_executable(${TEST_NAME} sqlite-amalgamation-3510100/sqlite3.c ${TEST_SRC})

    target_include_directories(${TEST_NAME} PRIVATE
        sqlite-amalgamation-3510100
        src
        ../shared_memory/include
    )

    target_compile_options(${TEST_NAME} PRIVATE $<$<CONFIG:Debug>:-g>)
    target_link_libraries(${TEST_NAME} shared_memory)

    add_test(NAME ${TEST_NAME} COMMAND ${TEST_NAME})
endforeach()
