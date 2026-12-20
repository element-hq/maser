#!/bin/sh
# Build maser for the browser into web/dist: cargo (wasm32) + wasm-bindgen + wasm-opt, and say
# how big it came out. Then serve web/dist with anything (`./web/serve.sh`).
# usage: web/build.sh [profile]   (default: release; `quick` builds in a fraction of the time)
# Needs: the network once (the translation engine's package), the wasm32-unknown-unknown target, wasm-bindgen-cli (the version Cargo.lock has), and
# for release wasm-opt (binaryen) and brotli.
set -e
cd "$(dirname "$0")/.."
PROFILE=${1:-release}
OUT=web/dist
# MASER_CALLS: the directory of a crate that builds maser with calls, to build in maser's place.
cargo build --target wasm32-unknown-unknown --profile "$PROFILE" --target-dir target ${MASER_CALLS:+--manifest-path "$MASER_CALLS/Cargo.toml"}
rm -rf "$OUT" && mkdir -p "$OUT"
wasm-bindgen "target/wasm32-unknown-unknown/$PROFILE/maser.wasm" --out-dir "$OUT" --target web --no-typescript
cp web/index.html web/callback.html web/_redirects assets/icon.png "$OUT"
# Bergamot (the translation engine, which the page fetches when a translation is first asked
# for): its npm package as published, the wrapper and the worker with the engine's own wasm.
B=target/bergamot-translator-0.4.9.tgz
[ -f $B ] || curl -sfL -o $B https://registry.npmjs.org/@browsermt/bergamot-translator/-/bergamot-translator-0.4.9.tgz
echo "9011be93222d839d7448ffdf00549d53ce8f541fd782ffc79779d1756397c41f  $B" | shasum -a 256 -c - >/dev/null
mkdir -p "$OUT/translate" && tar xzf $B -C "$OUT/translate" --strip-components 1 package/translator.js package/worker
f=$OUT/maser_bg.wasm
if [ "$PROFILE" = release ]; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    --enable-reference-types --strip-debug --strip-producers "$f" -o "$f"
fi
printf '%-8s raw %6d KB  gzip %6d KB  brotli %6d KB\n' "$PROFILE" $(( $(wc -c < "$f") / 1024 )) \
  $(( $(gzip -9c "$f" | wc -c) / 1024 )) $(( $(brotli -c -q 11 "$f" 2>/dev/null | wc -c) / 1024 ))
