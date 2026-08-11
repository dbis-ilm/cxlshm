# CXL graphs benchmark scripts

Cross-compile the `graphs` BFS operator, ship it to the CXL hosts, and run a
multi-host benchmark over `/dev/dax0.0`.

## Hosts
`dbcxla`, `dbcxlb`, `dbcxlc` (`*.prakinf.tu-ilmenau.de`), user `abaumstark`.
CXL shared memory is `/dev/dax0.0` (256 GiB on each). All hosts of a single run
must map the **same** `[CXL_MAPOFFSET, +CXL_MAPSIZE)` window or they will not
share memory — `run.sh` guarantees this by passing identical env vars.

## Workflow
```sh
scripts/build.sh        # cross-compile static x86_64 musl binary (cargo-zigbuild + zig)
scripts/deploy.sh       # scp the binary to every host (~/cxl_graphs/graphs)
scripts/fetch_graph.sh  # download + bunzip2 road-usa.mtx on every host
scripts/bench.sh test      # correctness smoke test (BFS + PageRank) on a random graph
scripts/bench.sh road      # road-usa.mtx BFS sweep
scripts/bench.sh pagerank  # road-usa.mtx PageRank sweep
scripts/bench.sh all       # everything, then print a summary
```

Config (hosts, paths, CXL window) lives in `common.sh`. When a node is down,
restrict the host set, e.g. `HOSTS_STR="dbcxla dbcxlc" scripts/bench.sh all`
(configs needing more hosts than available are skipped).

## What gets measured
For each configuration `run.sh` launches the binary on the first N hosts
simultaneously (same CXL window, a fresh non-overlapping offset per run) and
captures per-host logs in `results/<label>.<host>.log`.

`--algo bfs|pagerank` picks the algorithm; `--num-hosts` + `--pregel` pick the engine:
- `0` sequential baseline (single machine, reference)
- `1` host-local parallel (threads + SIMD, single machine)
- `N>=2` shared-memory engine over CXL (BFS: lock-synchronized shared frontier;
  PageRank: block-partitioned, barrier-synced, no locks)
- `N>=2 --pregel` message-passing engine over the CXL IPC rings
  (PageRank uses a sender-side combiner: one aggregated message per target vertex)

PageRank knobs: `--iters` (default 20), `--damping` (default 0.85).

`summarize.sh` collapses the logs into one table (`reached`/`matches` for BFS,
`max_abs_err` vs the sequential baseline for PageRank, and wall time).

## Notes
- Nodes `dbcxla`/`dbcxlb` in this testbed reset frequently; re-run `deploy.sh`
  (and `fetch_graph.sh`) after a reboot. `dbcxlc` is stable.
- Which hosts actually share one CXL pool is verified empirically by the smoke
  test (a passing multi-host `matches` line proves shared memory + coordination).
