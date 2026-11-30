#!/usr/bin/env bash
# scripts/macos/smoke-headless.sh APP [--arch x86_64|arm64]
#
# Headless smoke check of a built Nebulae.app. It never opens the app and never
# runs the app's main executable (no window, no GUI session needed). It is the
# only runtime evidence the Intel (x86_64) build gets, because the owner does not
# test on Intel hardware: an Intel build that passes this is build-verified and
# headless-smoke-checked, and its runtime is UNVERIFIED on Intel.
#
# Checks (all of them run, so one report lists every failure):
#   1. the app and its main executable exist (the executable is only looked up);
#   2. every Mach-O file is ARCH only (scripts/check-macos-app-arch.sh);
#   3. no image links a library that is missing, outside the bundle or
#      unresolvable: the load commands, as "otool -L" lists them, audited by
#      scripts/audit-macos-bundle.py --strict;
#   4. the bundled transmission-daemon runs its version command;
#   5. the bundled VLC runtime carries the Nebulae patch markers
#      (scripts/macos/check-vlc-patch-markers.sh).
#
# Exit status: 0 all passed, 1 at least one check failed, 2 usage error.
# Step 4 executes the bundled daemon, so run this on a machine of ARCH.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPTS="$(cd "$SCRIPT_DIR/.." && pwd)"

usage() { echo "usage: smoke-headless.sh APP [--arch x86_64|arm64]" >&2; exit 2; }
APP=""
ARCH="x86_64"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --arch) [ "$#" -ge 2 ] || usage; ARCH="$2"; shift 2 ;;
        -*) usage ;;
        *) [ -z "$APP" ] || usage; APP="$1"; shift ;;
    esac
done
[ -n "$APP" ] && [ -d "$APP" ] || usage
case "$ARCH" in arm64|x86_64) ;; *) usage ;; esac

status=0
bad() { echo "FAIL: $*" >&2; status=1; }

echo "=== Headless smoke check of $APP ($ARCH; the app is not launched) ==="

echo "--- 1. App layout"
EXE_NAME="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist" 2>/dev/null || true)"
if [ -z "$EXE_NAME" ]; then
    bad "Contents/Info.plist has no CFBundleExecutable"
elif [ ! -f "$APP/Contents/MacOS/$EXE_NAME" ]; then
    bad "main executable Contents/MacOS/$EXE_NAME is missing"
else
    echo "OK: main executable Contents/MacOS/$EXE_NAME present (not run)"
fi

echo "--- 2. Architecture of every Mach-O file"
bash "$SCRIPTS/check-macos-app-arch.sh" "$APP" "$ARCH" || bad "not every Mach-O file is $ARCH only"

echo "--- 3. Linked libraries (otool -L): none missing, none outside the bundle"
python3 -B "$SCRIPTS/audit-macos-bundle.py" --strict --arch "$ARCH" "$APP" || bad "an image links a missing or external library (above)"

echo "--- 4. Bundled transmission-daemon version command"
DAEMONS=()
while IFS= read -r -d '' f; do DAEMONS+=("$f"); done < <(find "$APP/Contents" -type f -name transmission-daemon -print0)
if [ "${#DAEMONS[@]}" -ne 1 ]; then
    bad "expected exactly one bundled transmission-daemon, found ${#DAEMONS[@]}"
else
    OUT="$(perl -e 'alarm 30; exec @ARGV' "${DAEMONS[0]}" --version 2>&1)"
    rc=$?
    if [ "$rc" -eq 0 ] && grep -Eq '^transmission-daemon [0-9]+\.[0-9]+' <<<"$OUT"; then
        echo "OK: $(head -n 1 <<<"$OUT")"
    else
        bad "bundled transmission-daemon --version failed (exit $rc): $(head -n 3 <<<"$OUT")"
    fi
fi

echo "--- 5. Patched VLC runtime markers"
VLC_DIRS=()
while IFS= read -r -d '' d; do VLC_DIRS+=("$d"); done < <(find "$APP/Contents/Resources" -type d -name vlc -path '*resources/vlc' -print0)
if [ "${#VLC_DIRS[@]}" -ne 1 ]; then
    bad "expected exactly one bundled resources/vlc, found ${#VLC_DIRS[@]}"
else
    bash "$SCRIPT_DIR/check-vlc-patch-markers.sh" "${VLC_DIRS[0]}" "$ARCH" || bad "the bundled VLC runtime is not the patched Nebulae runtime"
fi

echo
if [ "$status" -eq 0 ]; then
    echo "SMOKE PASSED ($ARCH): build verified, headless smoke only. Runtime on real hardware is UNVERIFIED."
else
    echo "SMOKE FAILED ($ARCH)" >&2
fi
exit "$status"
