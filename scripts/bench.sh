#!/usr/bin/env bash
# Full benchmark driver.
#
#   scripts/bench.sh test     # correctness smoke test on a random graph (2 + 3 hosts)
#   scripts/bench.sh road     # the road-usa.mtx benchmark sweep
#   scripts/bench.sh all      # both
#
# Each multi-host run uses a fresh CXL offset so runs never see each other's
# leftover shared state. Per-host logs land in results/<label>.<host>.log and a
# summary is written to results/summary_<mode>.txt.
source "$(dirname "$0")/common.sh"

RUN="$(dirname "$0")/run.sh"
STEP=0x200000000            # 8 GiB spacing == map size, so runs never overlap
run_idx=0

next_offset() {
    # base + run_idx*STEP, printed as hex
    printf "0x%x" $(( CXL_BASE_OFFSET + run_idx * STEP ))
    run_idx=$((run_idx + 1))
}

do_run() { # label nhosts -- args...
    local label="$1" n="$2"; shift 2; [ "${1:-}" = "--" ] && shift
    if [ "$n" -gt "${#HOSTS[@]}" ]; then
        echo "skip $label (needs $n hosts, have ${#HOSTS[@]})"
        return 0
    fi
    bash "$RUN" "$label" "$n" "$(next_offset)" -- "$@"
}

smoke_test() {
    echo "############ correctness smoke test (random graph) ############"
    local G=(--nodes 200000 --degree 16 --seed 7 --source 0)
    # single-host references (run only on the primary host via 1-host selection)
    do_run rnd_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run rnd_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
    do_run rnd_shared3 3 -- --num-hosts 3 "${G[@]}"
    do_run rnd_pregel3 3 -- --num-hosts 3 --pregel "${G[@]}"
    do_run rnd_part2 2 -- --num-hosts 2 --partitioned "${G[@]}"
    do_run rnd_part3 3 -- --num-hosts 3 --partitioned "${G[@]}"
}

road_bench() {
    echo "############ road-usa.mtx BFS benchmark ############"
    local G=(--mtx "$GRAPH_FILE" --source 0)
    # host-local references on a single machine
    do_run road_seq 1 -- --num-hosts 0 "${G[@]}"
    do_run road_hostpar 1 -- --num-hosts 1 "${G[@]}"
    # shared-frontier BFS
    do_run road_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run road_shared3 3 -- --num-hosts 3 "${G[@]}"
    # pregel message-passing BFS
    do_run road_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
    do_run road_pregel3 3 -- --num-hosts 3 --pregel "${G[@]}"
    # partitioned lock-free BFS (host-local topology, CXL only for frontier exchange)
    do_run road_part2 2 -- --num-hosts 2 --partitioned "${G[@]}"
    do_run road_part3 3 -- --num-hosts 3 --partitioned "${G[@]}"
}

pagerank_bench() {
    echo "############ road-usa.mtx PageRank benchmark ############"
    local G=(--algo pagerank --mtx "$GRAPH_FILE" --iters "${PR_ITERS:-20}")
    # references
    do_run pr_seq 1 -- --num-hosts 0 "${G[@]}"
    do_run pr_hostpar 1 -- --num-hosts 1 "${G[@]}"
    # shared-memory PageRank
    do_run pr_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run pr_shared3 3 -- --num-hosts 3 "${G[@]}"
    # pregel message-passing PageRank
    do_run pr_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
    do_run pr_pregel3 3 -- --num-hosts 3 --pregel "${G[@]}"
}

smoke_pagerank() {
    echo "############ PageRank correctness smoke test (random graph) ############"
    local G=(--algo pagerank --nodes 200000 --degree 16 --seed 7 --iters 15)
    do_run prnd_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run prnd_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
}

sssp_bench() {
    echo "############ road-usa.mtx SSSP benchmark ############"
    local G=(--algo sssp --mtx "$GRAPH_FILE" --source 0)
    do_run sssp_seq 1 -- --num-hosts 0 "${G[@]}"
    do_run sssp_hostpar 1 -- --num-hosts 1 "${G[@]}"
    do_run sssp_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run sssp_shared3 3 -- --num-hosts 3 "${G[@]}"
    do_run sssp_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
    do_run sssp_pregel3 3 -- --num-hosts 3 --pregel "${G[@]}"
}

smoke_sssp() {
    echo "############ SSSP correctness smoke test (random graph) ############"
    local G=(--algo sssp --nodes 200000 --degree 16 --seed 7 --source 0)
    do_run ssrnd_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run ssrnd_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
}

triangle_bench() {
    echo "############ road-usa.mtx Triangle Count benchmark ############"
    local G=(--algo triangle --mtx "$GRAPH_FILE")
    do_run tri_seq 1 -- --num-hosts 0 "${G[@]}"
    do_run tri_hostpar 1 -- --num-hosts 1 "${G[@]}"
    do_run tri_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run tri_shared3 3 -- --num-hosts 3 "${G[@]}"
    do_run tri_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
    do_run tri_pregel3 3 -- --num-hosts 3 --pregel "${G[@]}"
}

smoke_triangle() {
    echo "############ Triangle Count correctness smoke test (random graph) ############"
    local G=(--algo triangle --nodes 200000 --degree 16 --seed 7)
    do_run trirnd_shared2 2 -- --num-hosts 2 "${G[@]}"
    do_run trirnd_pregel2 2 -- --num-hosts 2 --pregel "${G[@]}"
}

case "${1:-all}" in
    test)     smoke_test; smoke_pagerank; smoke_sssp; smoke_triangle ;;
    road)     road_bench ;;
    pagerank) pagerank_bench ;;
    sssp)     sssp_bench ;;
    triangle) triangle_bench ;;
    all)      smoke_test; smoke_pagerank; smoke_sssp; smoke_triangle; road_bench; pagerank_bench; sssp_bench; triangle_bench ;;
    *) echo "usage: bench.sh test|road|pagerank|sssp|triangle|all"; exit 1 ;;
esac

echo
echo "############ summary ############"
bash "$(dirname "$0")/summarize.sh"
