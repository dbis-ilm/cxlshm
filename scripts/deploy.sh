#!/usr/bin/env bash
# Copy the cross-compiled binary to the hosts (all HOSTS, or the ones named as args).
source "$(dirname "$0")/common.sh"

[ -f "$BIN_LOCAL" ] || { echo "binary missing, run scripts/build.sh first"; exit 1; }

[ "$#" -gt 0 ] && HOSTS=("$@")

for h in "${HOSTS[@]}"; do
    echo "== $h =="
    rsh "$h" "mkdir -p $REMOTE_DIR"
    rcp "$BIN_LOCAL" "$h" "$REMOTE_DIR/graphs"
    rsh "$h" "chmod +x $REMOTE_DIR/graphs && $REMOTE_DIR/graphs --help >/dev/null 2>&1 && echo '  deployed + runs'"
done
