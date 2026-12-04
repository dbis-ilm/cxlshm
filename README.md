# CXL Shared Memory

Shared memory primitives and higher-level operations for CXL 2.0, supporting our research on inter-host memory sharing and cache-coherent fabric communication.

## Requirements

- A CXL 2.0 shared memory device, exposed as a DAX device at `/dev/dax0.0`
- Rust 1.100.0+

## Structure

### `shared_memory_rs/` — Rust implementation

The core library lives in `shm-cxl/`. It provides:

- **Core primitives** — cacheline-granular read/write/sync operations and ISA-specific prefetch instructions (`core/`)
- **Allocators** — bitmap, bump, and LLfree-backed memory management (`allocator/`)
- **Data structures** — ring buffer, hash map, vector, shared array (`core/structs/`)
- **Communication** — IPC pipes and MPI-style collectives (barrier, broadcast, gather, reduce, scatter) (`com/`)
- **Mutexes** — two-host and N-host lock implementations (`mutex/`)

The library builds as `rlib` and `cdylib` with a generated C header (via `cbindgen`).

The `playground/` directory contains test crates and benchmark applications for our papers (DIMES, CIDR, ASPLOS).

### `shared_memory_cpp/` — C++ wrapper

Thin C++ wrapper around the Rust library. Depends on `shm-cxl` being built first.

### `shared_memory/` — C implementation (old)

The original C version. Not actively developed. Use the Rust implementation instead.

### `scripts/` — cluster runner

`shmrun.py` deploys a binary to all CXL hosts over SSH, intended to be similar to `mpirun`. Each host's args and env are configured in a TOML file; see `exampl.cluster.toml`.

## Building

Build the core library:

```bash
cd shared_memory_rs
cargo build --lib -p shm_cxl
```

To generate the C header, `cbindgen` runs as a build dependency.

## License

MIT
