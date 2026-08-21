#!/bin/bash
# Bring up the "IP over CXL" TUN transport ON ONE HOST. The testbed sudo rule
# permits only the no-argument `tun` command; it drops privilege after setup.
#   bash hybrid_up.sh 3
#
# The tun bridge routes by the destination IP's last octet == the host's CXL
# machine_id, so the interface IP MUST be 10.0.0.<machine_id>. machine_id is
# assigned by CXL discovery (not host order), so we read it back from the tun
# and assign the matching IP. Prints "MID=<machine_id>" for the launcher.
set -e
n="$1"
[ "$n" = 3 ] || { echo "the sudo-safe no-argument TUN launch requires three hosts"; exit 2; }
cd "$(dirname "$0")"

pkill -x tun 2>/dev/null || true
sleep 1
export CXL_MAPOFFSET="${CXL_MAPOFFSET:-0x600000000}"
export CXL_MAPSIZE="${CXL_MAPSIZE:-1G}"
: > ip-cxl-tun.log
# Sudo is restricted to the exact TUN executable with no arguments. The binary
# bakes in three hosts, a 1 GiB mapping at 0x800000000, and MTU 65000 when sudo
# strips its environment. It drops back to SUDO_UID immediately after creating
# and configuring the interface.
nohup sudo "$HOME/tun" > ip-cxl-tun.log 2>&1 &

# Wait for CXL discovery to assign our machine_id.
mid=""
for _ in $(seq 1 60); do
    mid=$(grep -m1 -oE 'machine_id=[0-9]+' ip-cxl-tun.log | cut -d= -f2 || true)
    [ -n "$mid" ] && break
    sleep 0.5
done
[ -n "$mid" ] || { echo "ERROR: tun never reported machine_id"; tail ip-cxl-tun.log; exit 1; }

echo "MID=${mid}"
ip -brief addr show cxl
echo "hybrid transport up: 10.0.0.${mid}/24 on dev cxl"
