#!/bin/sh
# Cut a release: ./release.sh 0.1.1. Pushes the sibling checkouts' commits to the private
# maser-deps (one branch each) for CI, pins them in deps.lock, tags v<version> and pushes:
# .github/workflows/release.yml builds, signs and publishes from there.
set -e
cd "$(dirname "$0")"
V=${1:?usage: release.sh <version>}
[ -z "$(git status --porcelain -uno)" ] || { echo "uncommitted changes" >&2; exit 1; }
: > deps.lock
for d in matrix-rust-sdk ruma matrix-rust-rtc csfu; do
    [ -z "$(git -C "../$d" status --porcelain -uno)" ] || { echo "../$d has uncommitted changes" >&2; exit 1; }
    git -C "../$d" push -q -f https://github.com/maser-deps.git "HEAD:refs/heads/$d"
    echo "$d $(git -C "../$d" rev-parse HEAD)" >> deps.lock
done
git add deps.lock
git commit -qm "Release $V" --allow-empty
git tag "v$V"
git push origin HEAD "v$V"
