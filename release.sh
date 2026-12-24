#!/bin/sh
# Cut a release: ./release.sh 0.1.1. Stamps the version, tags v<version> and pushes to the remote
# this branch tracks: .github/workflows/release.yml builds, signs and publishes from there.
set -e
cd "$(dirname "$0")"
V=${1:?usage: release.sh <version>}
[ -z "$(git status --porcelain -uno)" ] || { echo "uncommitted changes" >&2; exit 1; }
cargo fmt --check || { echo "not rustfmt-clean: cargo fmt" >&2; exit 1; }
# Local builds say which release they follow (CI's are stamped with the tag itself).
sed -i '' "1,/^version = /s/^version = .*/version = \"$V\"/" Cargo.toml
cargo update --workspace --offline -q
git add Cargo.toml Cargo.lock
git commit -qm "Release $V" --allow-empty
git tag "v$V"
git push "$(git config "branch.$(git branch --show-current).remote")" HEAD "v$V"
