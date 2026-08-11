#!/usr/bin/env bash
# Parse the per-host result logs into one table.
source "$(dirname "$0")/common.sh"

printf "%-16s %-8s %-10s %-14s %s\n" LABEL HOSTS RESULT TIME DETAIL
printf -- "---------------------------------------------------------------------\n"

for log in "$RESULTS_DIR"/*.log; do
    [ -e "$log" ] || continue
    base=$(basename "$log" .log)
    label=${base%.*}
    host=${base##*.}

    # only summarize once per label (use the host that validated / timed)
    time=$(grep -hoE 'finished in [^,]*' "$log" | head -1 | sed 's/finished in //')
    [ -z "$time" ] && time=$(grep -hoE '\[[a-z_]+\] ([0-9]+ iters in )?[0-9][^ ]*' "$log" | head -1)
    result=$(grep -hoE 'matches|FAIL|reached [0-9]+/[0-9]+|max_abs_err=[^ ]*' "$log" | head -1)
    detail=$(grep -hoE 'Graph: nodes=[0-9]+ edges=[0-9]+' "$log" | head -1)

    [ -z "$time$result" ] && continue
    printf "%-16s %-8s %-10s %-14s %s\n" "$label" "$host" "${result:-?}" "${time:-?}" "$detail"
done | sort
