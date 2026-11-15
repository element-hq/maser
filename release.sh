#!/bin/sh
# Cut a release: ./release.sh 0.1.1. Pushes snapshots of the sibling checkouts to the private
# maser-deps (one branch each) for CI, pins them in deps.lock, tags v<version> and pushes:
# .github/workflows/release.yml builds, signs and publishes from there.
set -e
cd "$(dirname "$0")"
V=${1:?usage: release.sh <version>}
[ -z "$(git status --porcelain -uno)" ] || { echo "uncommitted changes" >&2; exit 1; }
cargo fmt --check || { echo "not rustfmt-clean: cargo fmt" >&2; exit 1; }
: > deps.lock
for d in matrix-rust-sdk ruma matrix-rust-rtc csfu matrix-rich-text-editor; do
    [ -z "$(git -C "../$d" status --porcelain -uno)" ] || { echo "../$d has uncommitted changes" >&2; exit 1; }
    # A snapshot of HEAD's tree without its history or its .github: the checkouts' own workflows
    # would run there (and pushing them needs a token with the `workflow` scope).
    sha=$(cd "../$d" && export GIT_INDEX_FILE="$(mktemp -u)" && git read-tree HEAD && git rm -rq --cached --ignore-unmatch .github \
        && git commit-tree "$(git write-tree)" -m "$d at $(git rev-parse HEAD), without .github" && rm -f "$GIT_INDEX_FILE")
    git -C "../$d" push -q -f https://github.com/maser-deps.git "$sha:refs/heads/$d"
    echo "$d $sha" >> deps.lock
done
# Local builds say which release they follow (CI's are stamped with the tag itself).
sed -i '' "1,/^version = /s/^version = .*/version = \"$V\"/" Cargo.toml
cargo update --workspace --offline -q
git add deps.lock Cargo.toml Cargo.lock
git commit -qm "Release $V" --allow-empty
git tag "v$V"
git push origin HEAD "v$V"
