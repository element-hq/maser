#!/bin/sh
# Build a profile and report binary size + peak RSS of a short headless-ish run.
# usage: ./size.sh [release|baseline]
set -e
cd "$(dirname "$0")"
P=${1:-release}
cargo build --profile "$P" 2>&1 | tail -1
BIN=target/$P/maser
printf '%-9s binary %6d KB' "$P" $(( $(stat -f%z "$BIN") / 1024 ))
otool -L "$BIN" | tail -n +2 | awk '{print $1}' | grep -v '^/usr/lib/\|^/System/' | sed 's/^/  non-system dylib: /' || true
# RSS: launch, wait for the login window, sample, quit.
"$BIN" & PID=$!
sleep "${WAIT:-3}"
printf '   after %ss: RSS %6d KB, footprint %s\n' "${WAIT:-3}" $(ps -o rss= -p $PID) "$(vmmap -summary $PID 2>/dev/null | grep -i 'physical footprint:' | head -1 | sed 's/.*footprint: *//')"
kill $PID 2>/dev/null; wait $PID 2>/dev/null || true
