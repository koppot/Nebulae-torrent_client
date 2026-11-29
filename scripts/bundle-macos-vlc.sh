#!/usr/bin/env bash
# scripts/bundle-macos-vlc.sh TARGET
#
# Stages the VLC runtime of the macOS app into src-tauri/resources/vlc. It is the
# one entry point that release.yml, candidate-build.yml and build-test.yml call,
# so the three cannot ship different runtimes again.
#
# TARGET aarch64-apple-darwin  (needs an arm64 Mac)
#   The Nebulae runtime:
#     1. downloads the official VLC 3.0.23 arm64 disk image; its SHA-256 is
#        pinned below, the VideoLAN checksum file is not trusted at run time;
#     2. scripts/build-vlc-runtime.sh builds libbluray 1.5.0 with its BD-J jars
#        and VLC 3.0.23 with all four patches in patches/vlc-3.0.23, including
#        bluray-playlist-id.patch. apply-vlc-patches.sh stops the build when a
#        patch does not apply or the patched sources differ from the recorded
#        hashes; no step falls back to an unpatched component;
#     3. scripts/stage-vlc-runtime.sh stages the result, relocates its
#        dependencies into the bundle and runs scripts/verify-vlc-runtime.sh.
#
# TARGET x86_64-apple-darwin  (needs a NATIVE Intel Mac: the macos-15-intel runner)
#   The same patched runtime, built the same way with NEBULAE_TARGET_ARCH=x86_64:
#   build-vlc-runtime.sh, stage-vlc-runtime.sh and verify-vlc-runtime.sh run on the
#   Intel host, because the Homebrew libraries they link exist only for the host
#   architecture. After staging, scripts/macos/check-vlc-patch-markers.sh checks
#   again that every image is x86_64 and the Nebulae patch markers are present.
#   This target NEVER bundles the unmodified official VLC: on any other machine,
#   or when a patch or marker is missing, it fails. The
#   patched Intel runtime has not been run on Intel hardware; the owner accepts
#   an Intel release that is build-verified and headless-smoke-checked only.
#
# Environment:
#   NEBULAE_VLC_WORK   work and download directory, shared with
#                      build-vlc-runtime.sh (default src-tauri/vlc-runtime-build)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
WORK="${NEBULAE_VLC_WORK:-$REPO_ROOT/src-tauri/vlc-runtime-build}"
export NEBULAE_VLC_WORK="$WORK"

VLC_VERSION="3.0.23"
# Published by VideoLAN next to the images:
#   https://download.videolan.org/pub/videolan/vlc/3.0.23/macosx/vlc-3.0.23-<arch>.dmg.sha256
SHA256_ARM64="fc6fac08d87f538517d44aca0c5e7a244b67c8c4cb589bf478363a7315fd5e0d"
SHA256_INTEL64="ec01530ce69d849dd057fba8876e68ac39bf279dc28de4e9c04e4aec11fc98db"

fail() { echo "ERROR: $*" >&2; exit 1; }

TARGET="${1:-}"
case "$TARGET" in
    aarch64-apple-darwin) DMG_ARCH="arm64";   DMG_SHA256="$SHA256_ARM64" ;;
    x86_64-apple-darwin)  DMG_ARCH="intel64"; DMG_SHA256="$SHA256_INTEL64" ;;
    *) fail "usage: bundle-macos-vlc.sh aarch64-apple-darwin|x86_64-apple-darwin" ;;
esac
[ "$(uname -s)" = "Darwin" ] || fail "bundle-macos-vlc.sh stages the macOS runtime and only runs on macOS"
if [ "$TARGET" = "x86_64-apple-darwin" ] && [ "$(uname -m)" != "x86_64" ]; then
    fail "x86_64-apple-darwin needs a native x86_64 Mac (macos-15-intel); this machine is $(uname -m). The unmodified official VLC is never bundled in its place."
fi

DMG_URL="https://download.videolan.org/pub/videolan/vlc/${VLC_VERSION}/macosx/vlc-${VLC_VERSION}-${DMG_ARCH}.dmg"
DOWNLOADS="$WORK/downloads"
DMG="$DOWNLOADS/vlc-${VLC_VERSION}-${DMG_ARCH}.dmg"
mkdir -p "$DOWNLOADS"

echo "=== VLC ${VLC_VERSION} runtime for ${TARGET} ==="

got=""
[ -f "$DMG" ] && got="$(shasum -a 256 "$DMG" | awk '{print $1}')"
if [ "$got" = "$DMG_SHA256" ]; then
    echo "    cached and verified: $(basename "$DMG")"
else
    [ -z "$got" ] || { echo "    cached $(basename "$DMG") does not match the pinned SHA-256; downloading again"; rm -f "$DMG"; }
    echo "    downloading $DMG_URL"
    curl -fL --retry 3 --retry-delay 2 -sS -o "$DMG.part" "$DMG_URL" || { rm -f "$DMG.part"; fail "download failed: $DMG_URL"; }
    got="$(shasum -a 256 "$DMG.part" | awk '{print $1}')"
    if [ "$got" != "$DMG_SHA256" ]; then
        rm -f "$DMG.part"
        fail "SHA-256 mismatch for $DMG_URL
  expected $DMG_SHA256
  actual   $got"
    fi
    mv "$DMG.part" "$DMG"
    echo "    SHA-256 verified: $(basename "$DMG")"
fi

MNT="$(mktemp -d "${TMPDIR:-/tmp}/nebulae-vlc-dmg.XXXXXX")"
cleanup() {
    hdiutil detach "$MNT" -quiet >/dev/null 2>&1 || true
    rmdir "$MNT" 2>/dev/null || true
}
trap cleanup EXIT
hdiutil attach "$DMG" -mountpoint "$MNT" -nobrowse -readonly -noautoopen -quiet \
    || fail "could not mount $DMG"
OFFICIAL_APP="$MNT/VLC.app"
[ -d "$OFFICIAL_APP/Contents/MacOS/lib" ] && [ -d "$OFFICIAL_APP/Contents/MacOS/plugins" ] \
    || fail "$DMG does not contain VLC.app with lib/ and plugins/"

case "$TARGET" in
    aarch64-apple-darwin)
        NEBULAE_TARGET_ARCH=arm64 "$SCRIPT_DIR/build-vlc-runtime.sh"
        VLC_OFFICIAL_APP="$OFFICIAL_APP" "$SCRIPT_DIR/stage-vlc-runtime.sh"
        ;;
    x86_64-apple-darwin)
        export NEBULAE_TARGET_ARCH=x86_64
        "$SCRIPT_DIR/build-vlc-runtime.sh"
        VLC_OFFICIAL_APP="$OFFICIAL_APP" "$SCRIPT_DIR/stage-vlc-runtime.sh"
        "$SCRIPT_DIR/macos/check-vlc-patch-markers.sh" "$REPO_ROOT/src-tauri/resources/vlc" x86_64
        ;;
esac
