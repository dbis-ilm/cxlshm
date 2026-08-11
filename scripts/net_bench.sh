#!/usr/bin/env bash
# Standard-network (TCP / MPI-style) BFS + PageRank benchmark, mirroring the CXL
# suite: 2-host and 3-host runs on road-usa and soc-twitter-2010, plus a random
# smoke test.
#
#   scripts/net_bench.sh test      # random-graph correctness smoke (2 + 3 hosts)
#   scripts/net_bench.sh road      # road-usa.mtx
#   scripts/net_bench.sh twitter   # soc-twitter-2010.mtx
#   scripts/net_bench.sh all
source "$(dirname "$0")/common.sh"

RUN="$(dirname "$0")/run_net.sh"
PORT="${NET_PORT:-9100}"
port_idx=0
next_port() { echo $((PORT + port_idx)); port_idx=$((port_idx + 1)); }

do_run() { # label nhosts -- args...
    local label="$1" n="$2"; shift 2; [ "${1:-}" = "--" ] && shift
    if [ "$n" -gt "${#HOSTS[@]}" ]; then
        echo "skip $label (needs $n hosts, have ${#HOSTS[@]})"
        return 0
    fi
    bash "$RUN" "$label" "$n" "$(next_port)" -- "$@"
}

smoke() {
    echo "############ net smoke test (random graph) ############"
    local G=(--nodes 200000 --degree 16 --seed 7 --source 0)
    for n in 1 2 3; do do_run "nrnd_bfs$n" "$n" -- --algo bfs "${G[@]}"; done
    for n in 1 2 3; do do_run "nrnd_pr$n"  "$n" -- --algo pagerank --iters 15 "${G[@]}"; done
}

graph_bench() { # <tag> <mtx-file>
    local tag="$1" mtx="$2"
    echo "############ net $tag benchmark ($mtx) ############"
    local B=(--algo bfs --mtx "$mtx" --source 0)
    local P=(--algo pagerank --mtx "$mtx" --iters "${PR_ITERS:-20}")
    for n in 1 2 3; do do_run "n${tag}_bfs$n" "$n" -- "${B[@]}"; done
    for n in 1 2 3; do do_run "n${tag}_pr$n"  "$n" -- "${P[@]}"; done
}

case "${1:-all}" in
    test)    smoke ;;
    road)    graph_bench road "road-usa.mtx" ;;
    twitter) graph_bench tw "soc-twitter-2010.mtx" ;;
    all)     smoke; graph_bench road "road-usa.mtx"; graph_bench tw "soc-twitter-2010.mtx" ;;
    *) echo "usage: net_bench.sh test|road|twitter|all"; exit 1 ;;
esac
