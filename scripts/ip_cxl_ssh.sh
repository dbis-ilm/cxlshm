#!/usr/bin/env bash
# Open MPI launch helper for temporary IP-over-CXL benchmark credentials.
set -euo pipefail

key=${IP_CXL_KEY:-"$HOME/cxl_graphs/.ip-cxl/id_ed25519"}
exec /usr/bin/ssh -i "$key" \
    -o BatchMode=yes \
    -o IdentitiesOnly=yes \
    -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=20 \
    "$@"
