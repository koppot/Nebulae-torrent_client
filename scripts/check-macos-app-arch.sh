#!/usr/bin/env bash
# scripts/check-macos-app-arch.sh APP EXPECTED_ARCH
#
# Fails unless every Mach-O file inside APP (a Nebulae.app, a DMG staging
# directory or any tree) contains exactly the architecture EXPECTED_ARCH
# (arm64 or x86_64). A universal binary, a different architecture or a tree with
# no Mach-O file at all fails: the check cannot vouch for what it did not see.
#
# This is the gate that blocks an Intel (x86_64) release while the helpers
# bundled into it (VLC, Transmission, Tailscale) are built for the arm64 runner.
set -uo pipefail

usage() { echo "usage: check-macos-app-arch.sh APP arm64|x86_64" >&2; exit 2; }
APP="${1:-}"
EXPECT="${2:-}"
[ -n "$APP" ] && [ -d "$APP" ] || usage
case "$EXPECT" in arm64|x86_64) ;; *) usage ;; esac

total=0
bad=0
while IFS= read -r -d '' f; do
    case "$(file -b "$f" 2>/dev/null)" in
        *Mach-O*) ;;
        *) continue ;;
    esac
    total=$((total + 1))
    archs="$(lipo -archs "$f" 2>/dev/null || true)"
    if [ "$archs" != "$EXPECT" ]; then
        bad=$((bad + 1))
        echo "FAIL: ${f#"$APP"/}: ${archs:-unreadable architecture} (expected $EXPECT only)" >&2
    fi
done < <(find "$APP" -type f -print0)

if [ "$total" -eq 0 ]; then
    echo "FAIL: no Mach-O file found under $APP; cannot confirm it is $EXPECT" >&2
    exit 1
fi
if [ "$bad" -ne 0 ]; then
    echo "FAIL: $bad of $total Mach-O files are not $EXPECT only" >&2
    exit 1
fi
echo "OK: all $total Mach-O files are $EXPECT only"
