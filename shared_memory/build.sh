#!/bin/bash

set -e

base_path="$(pwd)"
build_type="Debug"

cmake -S . -B build -DCMAKE_BUILD_TYPE=$build_type && \
    cmake --build build