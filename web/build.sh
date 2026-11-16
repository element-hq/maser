#!/bin/sh
# Build maser for the browser into web/dist: cargo (wasm32) + wasm-bindgen + wasm-opt, and say
# how big it came out. Then serve web/dist with anything (`./web/serve.sh`).
# usage: web/build.sh [profile]   (default: release; `quick` builds in a fraction of the time)
# Needs: the wasm32-unknown-unknown target, wasm-bindgen-cli (the version Cargo.lock has), and
# for release wasm-opt (binaryen) and brotli.
set -e
cd "$(dirname "$0")/.."
PROFILE=${1:-release}
OUT=web/dist
cargo build --target wasm32-unknown-unknown --profile "$PROFILE"
rm -rf "$OUT" && mkdir -p "$OUT"
wasm-bindgen "target/wasm32-unknown-unknown/$PROFILE/maser.wasm" --out-dir "$OUT" --target web --no-typescript
cp web/index.html web/callback.html assets/icon.png "$OUT"
f=$OUT/maser_bg.wasm
if [ "$PROFILE" = release ]; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    --enable-reference-types --strip-debug --strip-producers "$f" -o "$f"
fi
printf '%-8s raw %6d KB  gzip %6d KB  brotli %6d KB\n' "$PROFILE" $(( $(stat -f%z "$f") / 1024 )) \
  $(( $(gzip -9c "$f" | wc -c) / 1024 )) $(( $(brotli -c -q 11 "$f" 2>/dev/null | wc -c) / 1024 ))
