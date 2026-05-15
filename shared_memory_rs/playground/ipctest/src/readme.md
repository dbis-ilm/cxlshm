cd ~/mppviasharedmemory/shared_memory_rs
cargo build --release -p ipctest

# Scenario 1：ping 
# CXL-a:  ./target/release/ipctest --role=init ping
# CXL-b:  ./target/release/ipctest --role=follower ping
# Scenario 2：offset
# CXL-a:  ./target/release/ipctest --role=init offset
# CXL-b:  ./target/release/ipctest --role=follower offset
# Scenario 3：bidi
# CXL-a:  ./target/release/ipctest --role=init bidi
# CXL-b:  ./target/release/ipctest --role=follower bidi
# 场Scenario 4：drain
# CXL-a:  ./target/release/ipctest --role=init drain
# CXL-b:  ./target/release/ipctest --role=follower drain