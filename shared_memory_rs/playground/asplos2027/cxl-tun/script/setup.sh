#!/bin/bash

# Host A
ip addr add 10.0.0.1/24 dev tun0
ip link set tun0 up

# Host B
ip addr add 10.0.0.2/24 dev tun0
ip link set tun0 up
