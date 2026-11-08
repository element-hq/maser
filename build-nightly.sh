#!/bin/sh
# Smallest known configuration: nightly build-std + immediate-abort + fmt-debug=none
# (same flags as laser's build-nightly.sh). Needs `rustup toolchain install nightly` + rust-src.
set -e
cd "$(dirname "$0")"
TARGET=$(rustc -vV | sed -n 's/^host: //p')
RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Zfmt-debug=none -Zlocation-detail=none -Zshare-generics=yes" \
cargo +nightly build --release --target "$TARGET" --target-dir target-nightly \
  -Zbuild-std=std,panic_abort -Zbuild-std-features=optimize_for_size "$@"
BIN=target-nightly/$TARGET/release/maser
printf 'nightly   binary %6d KB\n' $(( $(stat -f%z "$BIN") / 1024 ))
