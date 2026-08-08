Intention is to have a IP socket that uses CXL shared memory for transport.

Ringbuffer to establish a connection between hosts
-> then switch to other data structure
-> For generic IP use jumbo frames with 2MB and alloc each via cxl alloc
-> release directly


##

ip addr add 
ip link set up 
ip route add

ip addr add 10.0.0.1/24 dev tun0
ip link set tun0 up
