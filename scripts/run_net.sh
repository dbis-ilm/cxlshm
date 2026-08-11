#!/usr/bin/env bash
# Launch the graphs binary on the first N hosts using the standard-network
# (TCP / MPI-style) engine. No CXL device is touched; ranks connect over TCP.
#
# usage: run_net.sh <label> <num_hosts> <port> -- <graphs args...>
source "$(dirname "$0")/common.sh"

label="$1"; n="$2"; port="${3:-9100}"; shift 3
[ "${1:-}" = "--" ] && shift
args=("$@")

sel=("${HOSTS[@]:0:$n}")

# Build the peer list of FQDN:port; each rank infers itself from its hostname.
peers=""
for h in "${sel[@]}"; do
    peers+="$(fqdn "$h"):$port,"
done
peers="${peers%,}"

echo ">> [$label] hosts=${sel[*]} peers=$peers args=${args[*]}"

pids=()
for h in "${sel[@]}"; do
    log="$RESULTS_DIR/${label}.${h}.log"
    rsh "$h" "cd $REMOTE_DIR && timeout 900 ./graphs --net --net-peers $peers ${args[*]}" \
        >"$log" 2>&1 &
    pids+=($!)
done

rc=0
for p in "${pids[@]}"; do wait "$p" || rc=1; done

grep -hE '^\[|matches|FAIL|reached|Loaded|finished|Graph:|net ' "$RESULTS_DIR/${label}."*.log 2>/dev/null | sort -u || true
return 0 2>/dev/null || exit 0
