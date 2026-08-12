#!/bin/bash
# Bring up the "IP over CXL" (Hybrid) transport ON ONE HOST. Requires root.
#   sudo bash hybrid_up.sh <num_hosts>
#
# The tun bridge routes by the destination IP's last octet == the host's CXL
# machine_id, so the interface IP MUST be 10.0.0.<machine_id>. machine_id is
# assigned by CXL discovery (not host order), so we read it back from the tun
# and assign the matching IP. Prints "MID=<machine_id>" for the launcher.
set -e
n="$1"
cd "$(dirname "$0")"

pkill -f './tun' 2>/dev/null || true
sleep 1
export CXL_MAPOFFSET="${CXL_MAPOFFSET:-0x600000000}"
export CXL_MAPSIZE="${CXL_MAPSIZE:-16G}"
: > tun.log
nohup ./tun --num-hosts "$n" --queues "${CXL_QUEUES:-4}" > tun.log 2>&1 &

# Wait for CXL discovery to assign our machine_id.
mid=""
for _ in $(seq 1 60); do
    mid=$(grep -m1 -oE 'machine_id=[0-9]+' tun.log | cut -d= -f2 || true)
    [ -n "$mid" ] && break
    sleep 0.5
done
[ -n "$mid" ] || { echo "ERROR: tun never reported machine_id"; tail tun.log; exit 1; }

ip addr flush dev cxl 2>/dev/null || true
ip addr add "10.0.0.${mid}/24" dev cxl
sysctl -w net.ipv6.conf.cxl.disable_ipv6=1 >/dev/null
ip link set cxl mtu "${CXL_MTU:-65535}"
ip link set cxl up

echo "MID=${mid}"
ip -brief addr show cxl
echo "hybrid transport up: 10.0.0.${mid}/24 on dev cxl"
