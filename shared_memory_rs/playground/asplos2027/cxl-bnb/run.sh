#!/bin/bash

cd /mnt/shared/lmartins/mppviasharedmemory/shared_memory_rs/playground/asplos2027/cxl-bnb/

export RUST_LOG=info
export RUST_BACKTRACE=1
export CARGO_PROFILE_RELEASE_DEBUG=true

inputfile="/mnt/shared/lmartins/mppviasharedmemory/shared_memory_rs/playground/asplos2027/cxl-bnb/test_data/hardinstances_pisinger/knapPI_11_50_1000.csv"

cargo build --release

targetBin="/home/laurinm/.cargo/globa-target/release/cxl-bnb"

case $1 in
    mpi)
        echo "Running MPI"
        mpirun -N 1 $targetBin --hostfile /mnt/shared/mpi_hostfile_ab --input-file="$inputfile" --fabric=MPI
    ;;
    cxl)
        if lsof "/dev/dax0.0" > /dev/null 2>&1; then
          echo "WARN: dax is already in use"
        fi

        echo "Running CXL"
        $targetBin --input-file="$inputfile" --fabric=CXL --num-hosts=2
    ;;
    cxlv2)
        if lsof "/dev/dax0.0" > /dev/null 2>&1; then
          echo "WARN: dax is already in use"
        fi

        echo "Running CXLv2"
        $targetBin --input-file="$inputfile" --fabric=CXLv2 --num-hosts=2
    ;;
    *)
        echo "Running Local"
        $targetBin --input-file="$inputfile"
    ;;
esac
