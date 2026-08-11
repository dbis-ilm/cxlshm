#!/bin/bash
# 9000
# 16384 -> 19GBit/s
# 32768 Doesnt work
# 65535 Doesnt work

sudo ip addr add 10.0.0.${1}/24 dev cxl
sudo sysctl -w net.ipv6.conf.cxl.disable_ipv6=1
sudo ip link set cxl mtu 16384
sudo ip link set cxl up
