#!/bin/sh
# assert-clean-tree.sh <label>
#
# Prints the output of "git status --porcelain" for the current worktree and
# exits 1 when it prints anything, untracked files included. build.rs stamps the
# binary "<sha>-dirty" for exactly that condition, so a build started or finished
# with output here cannot be a clean build. A git failure is a refusal too.
#
# Build scripts call it at three checkpoints: before copying inputs, after
# copying them, and after the build. Run it from the repository root.
set -u
label="${1:-checkpoint}"
if ! out=$(git status --porcelain 2>&1); then
    echo "==> git status --porcelain [$label]: git failed to run" >&2
    echo "$out" >&2
    exit 1
fi
echo "==> git status --porcelain [$label]:"
if [ -z "$out" ]; then
    echo "    (empty)"
    exit 0
fi
printf '%s\n' "$out" | sed 's/^/    /'
echo "REFUSED: the worktree is not clean at checkpoint '$label' (a -dirty build ID would follow)." >&2
exit 1
