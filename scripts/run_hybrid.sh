#!/usr/bin/env bash
# Run the network (TCP) graph engine over the "IP over CXL" (Hybrid) transport.
# Same message-passing BFS/PageRank as run_net.sh, but pointed at the 10.0.0.x
# addresses on the `cxl` tun interface, so TCP/IP flows over CXL.
#
# The cxl interface IP == the host's CXL machine_id (read from ip-cxl-tun.log), which
# is NOT the HOSTS launch order. So we pick, for an N-host run, the hosts whose
# machine_id is in 1..N and give each rank = machine_id-1 (IP 10.0.0.<rank+1>).
#
# Prerequisite: scripts/hybrid_up.sh already ran (with sudo) on every host.
#
# usage: run_hybrid.sh <label> <num_hosts> <port> -- <graphs args...>
source "$(dirname "$0")/common.sh"

label="$1"; n="$2"; port="${3:-9100}"; shift 3
[ "${1:-}" = "--" ] && shift
args=("$@")

peers=""
for i in $(seq 1 "$n"); do peers+="10.0.0.${i}:${port},"; done
peers="${peers%,}"

echo ">> [$label] n=$n peers=$peers args=${args[*]}"

pids=()
for h in "${HOSTS[@]}"; do
    mid=$(rsh "$h" "grep -m1 -oE 'machine_id=[0-9]+' $REMOTE_DIR/ip-cxl-tun.log 2>/dev/null | cut -d= -f2")
    [ -z "$mid" ] && { echo "  $h: no machine_id (tun not up?) — skipping"; continue; }
    [ "$mid" -gt "$n" ] && continue
    rank=$((mid - 1))
    log="$RESULTS_DIR/${label}.${h}.log"
    rsh "$h" "cd $REMOTE_DIR && timeout 900 ./graphs --net --net-rank $rank --net-peers $peers ${args[*]}" \
        >"$log" 2>&1 &
    pids+=($!)
done

rc=0
for p in "${pids[@]}"; do wait "$p" || rc=1; done

grep -hE '^\[|matches|FAIL|reached|Loaded|finished|Graph:' "$RESULTS_DIR/${label}."*.log 2>/dev/null | sort -u || true
return 0 2>/dev/null || exit 0
