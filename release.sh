#!/bin/sh
# Cut a release: ./release.sh 0.1.1. Pushes snapshots of the sibling checkouts to the private
# maser-deps (one branch each) for CI, pins them in deps.lock, tags v<version> and pushes to
# the remote this branch tracks: .github/workflows/release.yml builds, signs and publishes from there.
set -e
cd "$(dirname "$0")"
V=${1:?usage: release.sh <version>}
[ -z "$(git status --porcelain -uno)" ] || { echo "uncommitted changes" >&2; exit 1; }
cargo fmt --check || { echo "not rustfmt-clean: cargo fmt" >&2; exit 1; }
: > deps.lock
# A snapshot of a checkout's HEAD without its history or its .github (the checkouts' own workflows
# would run there, and pushing them needs a token with the `workflow` scope), pushed for CI.
snapshot() {
    [ -z "$(git -C "../$1" status --porcelain -uno)" ] || { echo "../$1 has uncommitted changes" >&2; exit 1; }
    sha=$(cd "../$1" && export GIT_INDEX_FILE="$(mktemp -u)" && git read-tree HEAD && git rm -rq --cached --ignore-unmatch .github \
        && git commit-tree "$(git write-tree)" -m "$1 at $(git rev-parse HEAD), without .github" && rm -f "$GIT_INDEX_FILE")
    git -C "../$1" push -q -f https://github.com/maser-deps.git "$sha:refs/heads/$1"
    echo "$1 $sha"
}
for d in matrix-rust-sdk-hadron matrix-rich-text-editor; do
    snapshot "$d" >> deps.lock
done
# The SDK's one private git dependency, at the commit Cargo.lock has (from cargo's own clone of it):
# CI fetches it from there in the repository's place.
R=$(sed -n 's|^source = "git+ssh://git@github.com/element-hq/openmls-dmls.git?rev=\([0-9a-f]*\).*|\1|p' Cargo.lock | head -1)
git -C "$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/git/db/openmls-dmls-* | head -1)" push -q -f https://github.com/maser-deps.git "$R:refs/heads/openmls-dmls"
# Local builds say which release they follow (CI's are stamped with the tag itself).
sed -i '' "1,/^version = /s/^version = .*/version = \"$V\"/" Cargo.toml
cargo update --workspace --offline -q
# The build with calls, where there is one beside us (../maser-calls-hadron): the checkouts it alone
# builds on (it lists them in `deps`, and keeps their pins in its own deps.lock), then itself,
# locked onto this version of maser.
C=maser-calls-hadron
if [ -d ../$C ]; then
    : > ../$C/deps.lock
    for d in $(cat ../$C/deps); do
        snapshot "$d" >> ../$C/deps.lock
    done
    (cd ../$C && cargo update --workspace --offline -q && git add deps.lock Cargo.lock && git commit -qm "maser $V" --allow-empty)
    snapshot $C >> deps.lock
fi
git add deps.lock Cargo.toml Cargo.lock
git commit -qm "Release $V" --allow-empty
git tag "v$V"
git push "$(git config "branch.$(git branch --show-current).remote")" HEAD "v$V"
