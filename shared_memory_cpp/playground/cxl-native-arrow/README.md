## PoC IDEA

Allocate arrow data structs directly on CXL.

Show that both hosts can run kernels on them.

## Setup

Host 1 creates the arrow datastruct

Host 2 just gets a pointer but can recreate local structs if needed.

Both run kernels independant.

## Building

Run 
```
cargo build --release
```
in `shrad_memorry_rs/shm-cxl` to build the shared object.

Then use 
```
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build
```
