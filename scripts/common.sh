#!/usr/bin/env bash
# Shared configuration for the CXL "graphs" BFS benchmark.
# Sourced by the other scripts. Edit host list / paths here.

set -euo pipefail

USER_NAME=abaumstark
DOMAIN=prakinf.tu-ilmenau.de

# Launch order == machine discovery order. First N entries are used for an N-host run.
# Override with e.g. HOSTS_STR="dbcxla dbcxlc" when a node is down.
if [ -n "${HOSTS_STR:-}" ]; then
    read -ra HOSTS <<< "$HOSTS_STR"
else
    HOSTS=(dbcxla dbcxlb dbcxlc)
fi

_self="${BASH_SOURCE[0]:-$0}"
PROJECT_ROOT="$(cd "$(dirname "$_self")/.." && pwd)"
RS_ROOT="$PROJECT_ROOT/shared_memory_rs"
TARGET=x86_64-unknown-linux-musl
BIN_LOCAL="$RS_ROOT/target/$TARGET/release/graphs"

REMOTE_DIR=cxl_graphs                 # relative to remote $HOME
RESULTS_DIR="$PROJECT_ROOT/results"

GRAPH_URL='https://zenodo.org/records/15698160/files/road-usa.mtx.bz2?download=1'
GRAPH_FILE=road-usa.mtx

# CXL mapping. ALL hosts of one run must map the exact same [offset,offset+size)
# region of /dev/dax0.0, otherwise they will not share memory.
CXL_MAPSIZE=${CXL_MAPSIZE:-8G}
CXL_BASE_OFFSET=${CXL_BASE_OFFSET:-0x600000000}   # 24 GiB, 2 MiB aligned

# Persistent, multiplexed SSH connections: open one master per host and reuse it
# for every command, so a whole benchmark is a handful of TCP/auth handshakes
# instead of hundreds (which trips the servers' connection rate limiting).
mkdir -p "$HOME/.ssh/cm"
SSH_OPTS=(-o BatchMode=yes -o ConnectTimeout=20 -o ServerAliveInterval=20
          -o ControlMaster=auto -o "ControlPath=$HOME/.ssh/cm/%r@%h:%p" -o ControlPersist=900)

fqdn() { echo "$1.$DOMAIN"; }
rsh()  { local h="$1"; shift; ssh "${SSH_OPTS[@]}" "$USER_NAME@$(fqdn "$h")" "$@"; }
rcp()  { scp "${SSH_OPTS[@]}" "$1" "$USER_NAME@$(fqdn "$2"):$3"; }

mkdir -p "$RESULTS_DIR"
