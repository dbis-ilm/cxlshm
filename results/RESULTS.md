# CXL multi-host BFS benchmark results

Real hardware: TU Ilmenau CXL testbed, shared `/dev/dax0.0` (256 GiB).
Binary: statically-linked x86_64 musl, cross-compiled from macOS/arm64 with
`cargo-zigbuild` (`scripts/build.sh`).

## Host availability
- **dbcxla** (48 cores) and **dbcxlc** (64 cores) were up and **share the same
  CXL pool** — verified empirically (multi-host runs discover each other and the
  BFS result matches the single-host baseline). They enumerate the dax device as
  minor 0 vs 1 respectively, but map the same physical memory.
- **dbcxlb** was **down for the whole session** (the a/b nodes reboot/reset
  frequently), so the 3-host configuration could not be run. All multi-host
  numbers below are **2 hosts: dbcxla + dbcxlc**.

All hosts of a run map the identical `CXL_MAPOFFSET`/`CXL_MAPSIZE=8G` window
(required to actually share memory); each run uses a fresh, non-overlapping
offset.

## road-usa (23,947,347 nodes, 28,854,312 edges → 57.7 M directed; source 0)

| configuration                     | where              | BFS time | correct |
|-----------------------------------|--------------------|---------:|:-------:|
| parallel .mtx load (per host)     | 1 host (48 thr)    | ~0.85 s  |   —     |
| sequential baseline (1 thread)    | 1 host             | 1.06 s   | ref     |
| host-local parallel (SIMD, 48 thr)| 1 host             | 8.94 s   |  yes    |
| **Pregel BFS (CXL IPC)**          | **2 hosts (CXL)**  | **9.26 s** | **yes** |
| shared-frontier BFS (lock-sync)   | 2 hosts (CXL)      | 82 s     |  no*    |

`*` The shared-frontier engine returns off-by-one distances for a subset of
vertices on this graph (see "Known issue"). The Pregel engine is correct.

### Interpretation
road-usa is a **road network: very high diameter (~6000 BFS levels) with tiny
per-level frontiers**. There is almost no width to parallelize, and every level
costs a global barrier (+ per-vertex cross-host coherence traffic for the shared
engine). Consequently the single-thread sequential baseline (1.06 s) beats every
parallel/distributed variant — this is expected and a well-known property of
level-synchronous BFS on road graphs. The distributed engines pay coordination
overhead they cannot amortize here; Pregel (host-local vertex state + batched
IPC messages, 7 ids/cacheline) is ~9× faster than the shared-frontier engine
because it avoids per-vertex cross-host locking and RMW.

## random graph (200,000 nodes, degree 16, low diameter; source 0)

| configuration               | where         | BFS time | correct |
|-----------------------------|---------------|---------:|:-------:|
| shared-frontier BFS         | 2 hosts (CXL) | 0.94 s   |  yes    |
| Pregel BFS (CXL IPC)        | 2 hosts (CXL) | 1.30 s   |  yes    |

On a normal low-diameter graph **both** engines are correct, and the
shared-frontier engine is faster (few levels → few barriers, and its coarse
lock is cheap when the frontier is wide).

## Known issue (shared-frontier engine on high-diameter graphs)
Fixed during this run: a cache-line false-sharing bug where two hosts appended
frontier entries to slots sharing a cacheline (`next.set` without invalidate) —
now an invalidate→modify→flush RMW (`ShmU64Array::set_rmw`). That removed the
gross corruption (16.5 M → a handful of off-by-one mismatches). A residual
cross-host coherence race remains that only manifests after thousands of levels
(road-usa), producing off-by-one distances for some vertices. It does **not**
appear on low-diameter graphs. The Pregel engine (no shared mutable frontier,
host-local vertex state, disjoint cacheline-aligned result writes) is unaffected
and is the recommended distributed engine.

## Library change required for large graphs
The CXL bitmap allocator caps a single allocation at `64 × CXL_ALLOC_MIN_SIZE`
(one 64-bit bitmap word). At the default 2 MiB block that is 128 MiB, but
road-usa's `col_idx` is ~462 MiB. `CXL_ALLOC_MIN_SIZE` was raised to 16 MiB
(→ up to 1 GiB per allocation).
