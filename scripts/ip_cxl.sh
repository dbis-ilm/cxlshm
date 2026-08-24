#!/usr/bin/env bash
# Configure and validate the repository's CXL-backed TUN transport on the
# benchmark hosts. The bridge gets a dedicated small DAX window and is started
# only for the IP-over-CXL benchmark phase.
#
#   scripts/ip_cxl.sh up 3
#   scripts/ip_cxl.sh check 3
#   scripts/ip_cxl.sh down 3
#
# The testbed sudo rule permits only the exact no-argument `tun` executable.
# The bridge drops back to the invoking user as soon as the interface is ready.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"

action=${1:-check}
n=${2:-${#HOSTS[@]}}
IP_CXL_OFFSET=${IP_CXL_OFFSET:-0x1800000000} # 96 GiB, beyond the direct-CXL pool
IP_CXL_MAPSIZE=${IP_CXL_MAPSIZE:-1G}
IP_CXL_MTU=${IP_CXL_MTU:-65000}
IP_CXL_INTERACTIVE=${IP_CXL_INTERACTIVE:-0}
marker=ip-cxl-paper-bench

[ "$n" -ge 2 ] && [ "$n" -le "${#HOSTS[@]}" ] || {
    echo "IP-over-CXL needs 2..${#HOSTS[@]} hosts (got $n)" >&2
    exit 2
}
sel=("${HOSTS[@]:0:$n}")

deploy_helpers() {
    local h
    for h in "${sel[@]}"; do
        rsh "$h" "mkdir -p \$HOME/$REMOTE_DIR"
        rcp "$SCRIPT_DIR/hybrid_up.sh" "$h" "$REMOTE_DIR/hybrid_up.sh"
        rcp "$SCRIPT_DIR/ip_cxl_ssh.sh" "$h" "$REMOTE_DIR/ip_cxl_ssh.sh"
    done
}

ensure_capability() {
    # Authorization is tested by the exact no-argument launch below. Do not
    # probe with extra arguments: the sudo rule intentionally rejects them.
    return 0
}

start_host() {
    local h="$1"
    rsh "$h" "cd \$HOME/$REMOTE_DIR && \
        env CXL_MAPOFFSET=$IP_CXL_OFFSET CXL_MAPSIZE=$IP_CXL_MAPSIZE \
        CXL_MTU=$IP_CXL_MTU bash hybrid_up.sh $n"
}

mid_for() {
    rsh "$1" "grep -m1 -oE 'machine_id=[0-9]+' \$HOME/$REMOTE_DIR/ip-cxl-tun.log 2>/dev/null | cut -d= -f2"
}

launcher_for() {
    local h mid
    for h in "${sel[@]}"; do
        mid=$(mid_for "$h" || true)
        [ "$mid" = 1 ] && { echo "$h"; return 0; }
    done
    return 1
}

install_ephemeral_mpi_key() {
    local launcher pub h
    launcher=$(launcher_for) || { echo "no TUN host has machine_id=1" >&2; return 1; }
    rsh "$launcher" "mkdir -p \$HOME/$REMOTE_DIR/.ip-cxl && chmod 700 \$HOME/$REMOTE_DIR/.ip-cxl; \
        rm -f \$HOME/$REMOTE_DIR/.ip-cxl/id_ed25519 \$HOME/$REMOTE_DIR/.ip-cxl/id_ed25519.pub; \
        ssh-keygen -q -t ed25519 -N '' -C '$marker' \
          -f \$HOME/$REMOTE_DIR/.ip-cxl/id_ed25519"
    pub=$(rsh "$launcher" "cat \$HOME/$REMOTE_DIR/.ip-cxl/id_ed25519.pub")
    for h in "${sel[@]}"; do
        rsh "$h" "mkdir -p \$HOME/$REMOTE_DIR/.ip-cxl; \
            touch \$HOME/.ssh/authorized_keys && chmod 600 \$HOME/.ssh/authorized_keys; \
            grep -v ' $marker\$' \$HOME/.ssh/authorized_keys \
              > \$HOME/$REMOTE_DIR/.ip-cxl/authorized_keys.clean || true; \
            cp \$HOME/$REMOTE_DIR/.ip-cxl/authorized_keys.clean \$HOME/.ssh/authorized_keys; \
            printf '%s\\n' '$pub' >> \$HOME/.ssh/authorized_keys"
    done
    echo "IP_CXL_LAUNCHER=$launcher"
}

remove_ephemeral_mpi_key() {
    local h
    for h in "${sel[@]}"; do
        rsh "$h" "if [ -f \$HOME/.ssh/authorized_keys ]; then \
            grep -v ' $marker\$' \$HOME/.ssh/authorized_keys \
              > \$HOME/$REMOTE_DIR/authorized_keys.ip-cxl-clean || true; \
            cp \$HOME/$REMOTE_DIR/authorized_keys.ip-cxl-clean \$HOME/.ssh/authorized_keys; \
            rm -f \$HOME/$REMOTE_DIR/authorized_keys.ip-cxl-clean; fi; \
            rm -rf \$HOME/$REMOTE_DIR/.ip-cxl" || true
    done
}

check_all() {
    local h mid seen=" " launcher expected_offset expected_size
    expected_offset=$((IP_CXL_OFFSET))
    case "$IP_CXL_MAPSIZE" in
    *G | *g) expected_size=$(( ${IP_CXL_MAPSIZE%[Gg]} * 1024 * 1024 * 1024 )) ;;
    *M | *m) expected_size=$(( ${IP_CXL_MAPSIZE%[Mm]} * 1024 * 1024 )) ;;
    *) expected_size=$((IP_CXL_MAPSIZE)) ;;
    esac
    for h in "${sel[@]}"; do
        mid=$(mid_for "$h" || true)
        [ -n "$mid" ] || { echo "$h: no TUN machine_id" >&2; return 1; }
        case "$seen" in *" $mid "*) echo "duplicate machine_id=$mid" >&2; return 1;; esac
        seen="$seen$mid "
        rsh "$h" "test -c /dev/dax0.0; pgrep -x tun >/dev/null; \
            test -S \$HOME/$REMOTE_DIR/tun.metrics.sock; \
            ip -4 -brief addr show cxl | grep -q '10.0.0.$mid/24'; \
            ip -o link show cxl | grep -q 'mtu $IP_CXL_MTU'; \
            grep -q 'len=$expected_size,offset=$expected_offset' \
              \$HOME/$REMOTE_DIR/ip-cxl-tun.log"
        echo "$h: machine_id=$mid ip=10.0.0.$mid"
    done
    launcher=$(launcher_for) || return 1
    for mid in $(seq 1 "$n"); do
        rsh "$launcher" "ping -I cxl -c 1 -W 3 10.0.0.$mid >/dev/null"
    done
    echo "IP_CXL_LAUNCHER=$launcher"
}

case "$action" in
up)
    deploy_helpers
    for h in "${sel[@]}"; do ensure_capability "$h"; done
    pids=()
    for h in "${sel[@]}"; do
        (start_host "$h") &
        pids+=("$!")
    done
    rc=0
    for p in "${pids[@]}"; do wait "$p" || rc=1; done
    if [ "$rc" != 0 ]; then
        echo >&2
        echo "IP-over-CXL bridge startup failed; inspect cxl_graphs/ip-cxl-tun.log on each host." >&2
        exit 1
    fi
    check_all
    install_ephemeral_mpi_key
    ;;
check)
    check_all
    ;;
keys)
    check_all
    install_ephemeral_mpi_key
    ;;
down)
    remove_ephemeral_mpi_key
    for h in "${sel[@]}"; do
        rsh "$h" "pkill -x tun || true; rm -f \$HOME/$REMOTE_DIR/tun.metrics.sock" || true
    done
    ;;
*)
    echo "usage: $0 {up|check|keys|down} [num-hosts]" >&2
    exit 2
    ;;
esac
