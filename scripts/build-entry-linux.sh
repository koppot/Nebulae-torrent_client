#!/bin/sh
# Nebulae Linux build entry script (task order 2026-11-26 §6.1).
#
# The ONLY inputs are an approved commit SHA and the expected version.
# Gates: clean tree at the approved HEAD, tools present, version match,
# compile gates — then the release.yml deb+rpm packaging.
#
# The AppImage is NOT built by this script: it needs the CI-only staging
# shuffle and squashfs injection (release.yml "Build Linux AppImage..." and
# "Inject bundled player + engine into AppImage"). Build it from CI or port
# those steps here as a separate approved change.
#
# Usage: ./scripts/build-entry-linux.sh --commit <SHA> --version 0.2.10
set -eu

COMMIT=""; VERSION=""; BASELINE="${NEBULAE_BASELINE_DEB:-}"
while [ $# -gt 0 ]; do
    case "$1" in
        --commit) COMMIT="$2"; shift 2 ;;
        --version) VERSION="$2"; shift 2 ;;
        --baseline) BASELINE="$2"; shift 2 ;;
        *) echo "unknown arg: $1" >&2; exit 2 ;;
    esac
done
[ -n "$COMMIT" ] && [ -n "$VERSION" ] || { echo "--commit and --version are required" >&2; exit 2; }

[ -d .git ] || { echo "run from the repository root" >&2; exit 1; }
# Checkpoint 1 of 3: before any input is copied (printed; non-empty output refuses).
sh ./scripts/assert-clean-tree.sh "before copying inputs" || { echo "REFUSED: dirty worktree" >&2; exit 1; }
HEAD_SHA=$(git rev-parse HEAD)
[ "$HEAD_SHA" = "$COMMIT" ] || { echo "REFUSED: HEAD $HEAD_SHA != approved $COMMIT" >&2; exit 1; }
echo "==> Commit gate passed: HEAD = $HEAD_SHA, worktree clean."

# Geo assets (locked input; fetched and hash-verified before the compile gates).
./scripts/fetch-geo-assets.sh
./scripts/check-geo-assets.sh

for tool in git node pnpm rustc cargo python3 strings sha256sum; do
    command -v "$tool" >/dev/null 2>&1 || { echo "REFUSED: missing tool: $tool" >&2; exit 1; }
done
echo "node $(node --version), pnpm $(pnpm --version), $(rustc --version)"

AVAIL_GB=$(df -BG . | awk 'NR==2{gsub("G","",$4); print $4}')
[ "$AVAIL_GB" -ge 30 ] || { echo "REFUSED: only ${AVAIL_GB}G free (need >= 30G)" >&2; exit 1; }

CONF_VERSION=$(python3 -c "import json;print(json.load(open('src-tauri/tauri.conf.json'))['version'])")
[ "$CONF_VERSION" = "$VERSION" ] || { echo "REFUSED: tauri.conf.json version $CONF_VERSION != expected $VERSION" >&2; exit 1; }
echo "==> Version gate passed: $CONF_VERSION."

# tsc needs node_modules, so the frozen install comes BEFORE the gates
# (build-entry-macos.sh does the same; a fresh clone has no node_modules).
pnpm install --frozen-lockfile
# generate_context! needs the gitignored frontendDist folder even for cargo check
mkdir -p dist
(cd src-tauri && cargo check && cargo clippy)
pnpm exec tsc --noEmit
echo "==> Compile gates passed (cargo check, cargo clippy, tsc --noEmit)."

./scripts/bundle-linux-transmission.sh

# Checkpoint 2 of 3: after copying inputs (staging must never modify tracked files).
sh ./scripts/assert-clean-tree.sh "after copying inputs" || { echo "REFUSED: the worktree is dirty after staging" >&2; exit 1; }

pnpm tauri build --bundles deb,rpm

# Checkpoint 3 of 3: after the build (printed even when the build ID check below fails).
sh ./scripts/assert-clean-tree.sh "after build" || { echo "REFUSED: the worktree is dirty after the build" >&2; exit 1; }

# The built binary must report a CLEAN source (build.rs stamps -clean/-dirty).
# Search for the EXPECTED full "<commit>-clean" id first; the generic
# pattern is only a reporting fallback (a stale first match must not decide
# the provenance check).
BUILD_ID_IN_BIN=$(strings -a src-tauri/target/release/nebulae 2>/dev/null | grep -m1 -o "$HEAD_SHA-\(clean\|dirty\)" || true)
if [ -z "$BUILD_ID_IN_BIN" ]; then
    BUILD_ID_IN_BIN=$(strings -a src-tauri/target/release/nebulae 2>/dev/null | grep -m1 -o '[0-9a-f]\{40\}-\(clean\|dirty\)' || true)
fi
if [ "$BUILD_ID_IN_BIN" = "$HEAD_SHA-clean" ]; then
    echo "==> Built provenance: $BUILD_ID_IN_BIN"
else
    echo "FAIL: the built Linux binary reports build_id '$BUILD_ID_IN_BIN' (expected $HEAD_SHA-clean); not delivered" >&2; exit 1
fi
for f in src-tauri/target/release/bundle/deb/*.deb src-tauri/target/release/bundle/rpm/*.rpm; do
    [ -f "$f" ] || continue
    echo "==> artifact: $f  size $(stat -c%s "$f")  sha256 $(sha256sum "$f" | awk '{print $1}')"
done

# Baseline-diff gate (completeness rules item 1). --baseline <accepted.deb>
# (or NEBULAE_BASELINE_DEB): the deb payload is extracted with dpkg-deb into
# a temp dir and compared against the new deb payload by relative path; every
# difference must be classified in scripts/baseline-allow/linux.tsv.
BASELINE_STATUS="NOT RUN (no baseline passed)"
if [ -n "$BASELINE" ]; then
    [ -f "$BASELINE" ] || { echo "FAIL: baseline deb not found: $BASELINE" >&2; exit 1; }
    command -v dpkg-deb >/dev/null 2>&1 || { echo "FAIL: dpkg-deb not available" >&2; exit 1; }
    NEW_DEB=$(ls src-tauri/target/release/bundle/deb/*.deb 2>/dev/null | head -n 1)
    [ -n "$NEW_DEB" ] || { echo "FAIL: no .deb produced; cannot run the baseline-diff gate" >&2; exit 1; }
    TMPB=$(mktemp -d /tmp/nebulae-baseline.XXXXXX) || { echo "FAIL: mktemp failed" >&2; exit 1; }
    if ! dpkg-deb -x "$BASELINE" "$TMPB/baseline" || ! dpkg-deb -x "$NEW_DEB" "$TMPB/candidate"; then
        rm -rf "$TMPB"
        echo "FAIL: dpkg-deb could not extract an installer payload" >&2
        exit 1
    fi
    # python3 <path>: a lost exec bit cannot break the gate. Exit 3 = differences
    # not classified; any other non-zero = the gate could not run.
    GATE_RC=0
    python3 scripts/baseline_diff.py \
        --baseline "$TMPB/baseline" \
        --candidate "$TMPB/candidate" \
        --allow scripts/baseline-allow/linux.tsv \
        --report "$(dirname "$NEW_DEB")/baseline-diff.md" || GATE_RC=$?
    case "$GATE_RC" in
        0) BASELINE_STATUS="PASS vs $(basename "$BASELINE")" ;;
        3) echo "FAIL: baseline-diff gate — differences not classified in scripts/baseline-allow/linux.tsv (report: $(dirname "$NEW_DEB")/baseline-diff.md)" >&2
           rm -rf "$TMPB"; exit 1 ;;
        *) echo "FAIL: baseline-diff gate COULD NOT RUN (exit $GATE_RC; 126/127 = not executable or not found, 4 = cannot read an input). Not a classification result." >&2
           rm -rf "$TMPB"; exit 1 ;;
    esac
    rm -rf "$TMPB"
fi
echo "==> baseline-diff gate: $BASELINE_STATUS"
echo "Record artifact names, sizes, SHA-256s, gate results and duration on the Task 5 report page."
