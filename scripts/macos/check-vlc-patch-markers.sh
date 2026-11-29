#!/usr/bin/env bash
# scripts/macos/check-vlc-patch-markers.sh VLC_DIR ARCH
#
# Fails unless the VLC runtime in VLC_DIR is the PATCHED Nebulae runtime for ARCH
# (arm64 or x86_64). VLC_DIR is src-tauri/resources/vlc, or the same folder inside
# a built Nebulae.app. It checks, with the same tests as verify-vlc-runtime.sh:
#
#   - every Mach-O file under VLC_DIR is ARCH only (no universal or foreign image);
#   - libvlc.5.dylib exports the three Nebulae API functions (navigate_menu,
#     get_bluray_playlist_id, get_bluray_menu_open);
#   - libvideotoolbox_plugin.dylib has the VT-305 symbol;
#   - liblibbluray_plugin.dylib contains the bluray-playlist-id and
#     bluray-menu-open strings.
#
# The unmodified official VideoLAN runtime has none of these markers, so it cannot
# pass. This script does not prove the patches work, only that the patched build
# is what was staged.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fail() { echo "FAIL: $*" >&2; exit 1; }
usage() { echo "usage: check-vlc-patch-markers.sh VLC_DIR arm64|x86_64" >&2; exit 2; }

DIR="${1:-}"
ARCH="${2:-}"
[ -n "$DIR" ] && [ -d "$DIR" ] || usage
case "$ARCH" in arm64|x86_64) ;; *) usage ;; esac

LIBVLC="$DIR/lib/libvlc.5.dylib"
VT="$DIR/plugins/libvideotoolbox_plugin.dylib"
BLURAY="$DIR/plugins/liblibbluray_plugin.dylib"
for f in "$LIBVLC" "$VT" "$BLURAY"; do
    [ -f "$f" ] || fail "required file missing: ${f#"$DIR"/}"
done

bash "$SCRIPT_DIR/../check-macos-app-arch.sh" "$DIR" "$ARCH" || fail "VLC runtime is not $ARCH only"

has_string() {
    local tmp rc=0
    tmp="$(mktemp)"
    strings -a "$1" >"$tmp"
    grep -qF -- "$2" "$tmp" || rc=$?
    rm -f "$tmp"
    return "$rc"
}

EXPORTS="$(dyld_info -exports "$LIBVLC" 2>/dev/null || nm -gU "$LIBVLC" 2>/dev/null || true)"
for sym in _libvlc_media_player_navigate_menu _libvlc_media_player_get_bluray_playlist_id _libvlc_media_player_get_bluray_menu_open; do
    grep -q "$sym" <<<"$EXPORTS" || fail "libvlc.5.dylib does not export ${sym#_}: this is not the patched runtime"
    echo "OK: libvlc.5.dylib exports ${sym#_}"
done

VT_SYMS="$(nm -nm "$VT" 2>/dev/null || true)"
grep -q "VTDecompressionSessionCanAcceptFormatDescription" <<<"$VT_SYMS" \
    || fail "libvideotoolbox_plugin.dylib lacks the VT-305 patch symbol"
echo "OK: libvideotoolbox_plugin.dylib contains the VT-305 patch"

has_string "$BLURAY" "bluray-playlist-id" || fail "liblibbluray_plugin.dylib lacks the bluray-playlist-id patch"
echo "OK: liblibbluray_plugin.dylib contains the bluray-playlist-id patch"
has_string "$BLURAY" "bluray-menu-open" || fail "liblibbluray_plugin.dylib lacks the bluray-menu-first patch"
echo "OK: liblibbluray_plugin.dylib contains the bluray-menu-first patch"
echo "OK: patched Nebulae VLC runtime for $ARCH in $DIR"
