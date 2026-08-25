#!/bin/bash

export RUST_LOG=debug
export RUST_BACKTRACE=1
export CARGO_PROFILE_RELEASE_DEBUG=true

inputfile="/Users/laurinmartins/VM Share/Projects/TUI/SharedMemory/shared_memory_rs/playground/asplos2027/cxl-bnb/test_data/smallcoeff_pisinger/knapPI_1_50_1000.csv"

case $1 in
    mpi)
        mpirun -N 1 cargo run
    ;;
    *)
        cargo run -- --input-file="$inputfile"
    ;;
esac
