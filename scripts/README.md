# CXL benchmark scripts

## paper_bench.sh — the paper benchmark (all kernels, one CSV)

`paper_bench.sh` is the driver for the ASPLOS'27 evaluation: it downloads two
standard datasets per algorithm, builds and ships the binaries, runs every
algorithm x variant x dataset x host-count combination, and writes one tidy CSV.

```sh
scripts/paper_bench.sh              # fetch + build + run everything
scripts/paper_bench.sh plan         # print the run matrix, run nothing
scripts/paper_bench.sh fetch        # only stage datasets (locally and on all hosts)
scripts/paper_bench.sh run          # only run
scripts/paper_bench.sh csv          # re-summarise results/bench.csv
```

Output is `results/bench_<stamp>.csv`, copied to `results/bench.csv`. One row per
`(algorithm, variant, dataset, hosts, repeat)`, so a bar plot is a group-by:

```python
df = pd.read_csv("results/bench.csv")
df = df[df.status == "ok"]
df.groupby(["algorithm", "variant", "dataset"]).wall_s.median().unstack().plot.bar()
```

Columns: `run_id, started_at, algorithm, variant, class, dataset, dataset_kind,
dataset_detail, hosts, threads, repeat, wall_s, kernel_s, load_s, cxl_load_s,
cxl_store_s, wait_spins, status, validation, exit_code, log, cmd`. `wall_s` is
end-to-end process time (the slowest host for a multi-host run), `kernel_s` the
algorithm's own reported time, and `load_s` the dataset ingest. `cxl_load_s` and
`cxl_store_s` are accumulated scoped access durations (including concurrent
worker-thread time), with the maximum process total selected across participating
hosts; `wait_spins` is summed across their processes. The access durations are
work totals rather than a partition of wall time, so plot them as grouped bars,
not stacked under `wall_s`. All three are numeric zero for variants that do not
touch CXL, which keeps the CSV directly plottable.

### Datasets

| kernel | datasets (`PROFILE=small` / `PROFILE=full`) | source |
|---|---|---|
| bfs, sssp, pagerank, triangle | `belgium_osm` + `as-Skitter` / `road_usa` + `com-Orkut` | SuiteSparse (DIMACS10, SNAP) |
| kmeans | `uci-covtype` + `uci-census1990` / `uci-covtype` + `uci-higgs` | UCI |
| minisat | `satlib-uf250` + `satlib-flat200` / `satlib-par16` + `satlib-flat200` | SATLIB |
| sort | `keys-2p22/24` / `keys-2p26/28` | Sort Benchmark sizing, keys generated in-engine |
| matmul | `hpl-n1024/2048` / `hpl-n4096/8192` | HPL sizing, matrix generated |
| stencil | `jacobi-2k-50`, … | HPCG/NPB sizing, grid generated |

Every kernel pairs one high-diameter / low-degree input with one power-law or
larger input, following the GAP Benchmark Suite's rationale. Sort, matmul and
stencil have no file input in the crates — their standard inputs are generators,
not files — so they run two standardised instances each and are marked
`dataset_kind=generated` in the CSV.

### Knobs

`MODE=auto|local|cluster` (auto = cluster if the CXL hosts answer),
`PROFILE=small|full`, `ALGOS`, `HOST_COUNTS="2 3"`, `REPEATS=3`, `THREADS`,
`RUN_TIMEOUT`, `MAX_POINTS` (cap k-means rows), `WITH_MPI=1` (adds the MPI
baselines and the MPI-only `minisat`). Host list, SSH setup and the CXL window
come from `common.sh`; in local mode the multi-host rows are still emitted, with
`status=skipped_no_cxl`.

## CXL graphs benchmark scripts (legacy `graphs` binary)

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
