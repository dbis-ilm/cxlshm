#!/usr/bin/env bash
# Launch the graphs binary on the first N hosts simultaneously, all mapping the
# same CXL region, and collect per-host logs.
#
# usage: run.sh <label> <num_hosts> <offset_hex> -- <graphs args...>
source "$(dirname "$0")/common.sh"

label="$1"; n="$2"; offset="$3"; shift 3
[ "${1:-}" = "--" ] && shift
args=("$@")

sel=("${HOSTS[@]:0:$n}")
echo ">> [$label] hosts=${sel[*]} offset=$offset size=$CXL_MAPSIZE args=${args[*]}"

pids=()
for h in "${sel[@]}"; do
    log="$RESULTS_DIR/${label}.${h}.log"
    rsh "$h" "cd $REMOTE_DIR && CXL_MAPOFFSET=$offset CXL_MAPSIZE=$CXL_MAPSIZE timeout 600 ./graphs ${args[*]}" \
        >"$log" 2>&1 &
    pids+=($!)
done

rc=0
for p in "${pids[@]}"; do wait "$p" || rc=1; done

# Surface the result / timing lines from whichever host acted as machine 1.
grep -hE '^\[|matches|FAIL|reached|Loaded|finished|Graph:' "$RESULTS_DIR/${label}."*.log 2>/dev/null | sort -u || true
return 0 2>/dev/null || exit 0
