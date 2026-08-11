#!/usr/bin/env bash
# Cross-compile the `graphs` benchmark binary to a static x86_64 Linux musl ELF.
# Uses cargo-zigbuild (zig as the cross-linker) so it builds from macOS/arm64.
source "$(dirname "$0")/common.sh"
[ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"

cd "$RS_ROOT"
RUSTFLAGS="-C target-feature=+crt-static" \
    cargo zigbuild -p graphs --release --target "$TARGET"

echo "----"
file "$BIN_LOCAL"
ls -lh "$BIN_LOCAL"
