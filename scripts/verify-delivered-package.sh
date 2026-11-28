#!/usr/bin/env bash
# scripts/verify-delivered-package.sh DMG_PATH UPDATER_TAR_PATH APPROVED_SHA BUILD_RECORD_JSON
#
# Post-delivery verification gate enforcing:
# 1. Mounts candidate DMG read-only.
# 2. Verifies Nebulae.app/Contents/_CodeSignature/CodeResources exists.
# 3. Runs codesign --verify --deep --strict on Nebulae.app.
# 4. Verifies nested helper signatures (transmission-daemon, tailscaled).
# 5. Verifies mounted volume has .VolumeIcon.icns and kHasCustomIcon bit (GetFileInfo -aC).
# 6. Verifies outer DMG file has com.apple.FinderInfo, com.apple.ResourceFork, and kHasCustomIcon bit.
# 7. Verifies detached updater signature on updater/Nebulae.app.tar.gz via verify-payload-signature.
# 8. Runs scripts/verify-release-provenance.py on the app's Nebulae binaries and
#    the updater tarball (embedded <APPROVED_SHA>-clean build ID, build record).
# 9. Fails delivery task immediately (exit 1) if any check fails.
#
# The paths, SHA and record are required: a default path would let a stale
# package pass as the delivered one.
#
# Candidate mode: scripts/verify-delivered-package.sh --candidate DMG UPDATER_TAR SHA RECORD
# is for NOT-A-RELEASE-ASSET candidate builds, which carry no production-key updater
# signature. It skips step 7 (the production-key signature check), requires the build
# record to carry the NOT-A-RELEASE-ASSET marker, and tolerates a missing updater
# tarball. Everything else (DMG, codesign, embedded <SHA>-clean IDs) still runs. A
# candidate pass never qualifies a package for publishing: release mode (no flag) is the
# only mode that does, and verify-release-provenance.py refuses candidate records there.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

CANDIDATE=0
if [[ "${1:-}" == "--candidate" ]]; then
    CANDIDATE=1
    shift
fi

DMG_PATH="${1:?usage: $0 DMG_PATH UPDATER_TAR_PATH APPROVED_SHA BUILD_RECORD_JSON}"
UPDATER_PATH="${2:?usage: $0 DMG_PATH UPDATER_TAR_PATH APPROVED_SHA BUILD_RECORD_JSON}"
APPROVED_SHA="${3:?usage: $0 DMG_PATH UPDATER_TAR_PATH APPROVED_SHA BUILD_RECORD_JSON}"
BUILD_RECORD="${4:?usage: $0 DMG_PATH UPDATER_TAR_PATH APPROVED_SHA BUILD_RECORD_JSON}"
DMG_PATH="$(cd "$(dirname "$DMG_PATH")" && pwd)/$(basename "$DMG_PATH")"
if [[ -f "$UPDATER_PATH" ]]; then
    UPDATER_PATH="$(cd "$(dirname "$UPDATER_PATH")" && pwd)/$(basename "$UPDATER_PATH")"
fi
UPDATER_SIG_PATH="${UPDATER_PATH}.sig"

fail() {
    printf "\n❌ GATE VERIFICATION FAILED: %s\n" "$*" >&2
    exit 1
}

pass() {
    printf "✅ %s\n" "$*"
}

log() {
    printf "=== %s ===\n" "$*"
}

if [[ "$CANDIDATE" -eq 1 ]]; then
    log "CANDIDATE CHECK (NOT-A-RELEASE-ASSET): production-key updater signature check is skipped; not a release gate"
else
    log "Running Post-Delivery Verification Gate on Candidate Packages"
fi

# -----------------------------------------------------------------------------
# Check 1: Outer DMG File Existence and Finder Custom Icon Attributes
# -----------------------------------------------------------------------------
log "1. Verifying Outer DMG File Attributes & Branding"
[[ -f "$DMG_PATH" ]] || fail "DMG file not found at $DMG_PATH"
[[ -s "$DMG_PATH" ]] || fail "DMG file is empty (0 bytes): $DMG_PATH"

pass "DMG file exists ($(stat -f '%z' "$DMG_PATH") bytes): $DMG_PATH"

# Outer DMG Finder custom icon bit (kHasCustomIcon = 0x0400)
DMG_ICON_BIT="$(GetFileInfo -aC "$DMG_PATH" 2>/dev/null || echo "0")"
if [[ "$DMG_ICON_BIT" != "1" ]]; then
    fail "Outer DMG does not have kHasCustomIcon bit set (GetFileInfo -aC returned: $DMG_ICON_BIT)"
fi
pass "Outer DMG kHasCustomIcon bit verified (1)"

# Outer DMG extended attributes (FinderInfo and ResourceFork)
XATTRS="$(xattr "$DMG_PATH" 2>/dev/null || true)"
if ! echo "$XATTRS" | grep -q "com.apple.FinderInfo"; then
    fail "Outer DMG missing com.apple.FinderInfo extended attribute"
fi
if ! echo "$XATTRS" | grep -q "com.apple.ResourceFork"; then
    fail "Outer DMG missing com.apple.ResourceFork extended attribute"
fi
pass "Outer DMG com.apple.FinderInfo and com.apple.ResourceFork attributes verified"

# -----------------------------------------------------------------------------
# Check 2: Mount DMG Read-Only and Audit Volume Attributes
# -----------------------------------------------------------------------------
log "2. Mounting Candidate DMG Read-Only"
MNT_DIR="$(mktemp -d /tmp/nebulae-verify-dmg.XXXXXX)"
DETACH_NEEDED=0

cleanup() {
    if [[ "$DETACH_NEEDED" -eq 1 && -d "$MNT_DIR" ]]; then
        hdiutil detach "$MNT_DIR" -force >/dev/null 2>&1 || diskutil eject "$MNT_DIR" >/dev/null 2>&1 || true
    fi
    rm -rf "$MNT_DIR"
}
trap cleanup EXIT

hdiutil attach "$DMG_PATH" -nobrowse -readonly -mountpoint "$MNT_DIR" >/dev/null 2>&1 || \
    diskutil image attach "$DMG_PATH" --mountOptions nobrowse --readOnly --mountPoint "$MNT_DIR" >/dev/null 2>&1 || \
    fail "Failed to mount DMG read-only at $MNT_DIR"
DETACH_NEEDED=1
pass "DMG mounted read-only at $MNT_DIR"

log "3. Verifying Mounted Volume Custom Icon Metadata"
[[ -f "$MNT_DIR/.VolumeIcon.icns" ]] || fail "Mounted volume missing .VolumeIcon.icns"
[[ -s "$MNT_DIR/.VolumeIcon.icns" ]] || fail "Mounted volume .VolumeIcon.icns is empty"
pass "Volume embedded .VolumeIcon.icns verified ($(stat -f '%z' "$MNT_DIR/.VolumeIcon.icns") bytes)"

VOL_ICON_BIT="$(GetFileInfo -aC "$MNT_DIR" 2>/dev/null || echo "0")"
if [[ "$VOL_ICON_BIT" != "1" ]]; then
    fail "Mounted volume root does not have kHasCustomIcon bit set (returned: $VOL_ICON_BIT)"
fi
pass "Mounted volume kHasCustomIcon bit verified (1)"

# -----------------------------------------------------------------------------
# Check 3: Audit Payload Integrity and Code Signatures
# -----------------------------------------------------------------------------
log "4. Auditing Nebulae.app Payload Integrity & Signatures"
APP_DIR="$MNT_DIR/Nebulae.app"
[[ -d "$APP_DIR" ]] || fail "Mounted DMG does not contain Nebulae.app"

# Verify _CodeSignature/CodeResources
CODE_RESOURCES="$APP_DIR/Contents/_CodeSignature/CodeResources"
[[ -f "$CODE_RESOURCES" ]] || fail "CRITICAL OMISSION: $APP_DIR is missing Contents/_CodeSignature/CodeResources"
[[ -s "$CODE_RESOURCES" ]] || fail "Contents/_CodeSignature/CodeResources is empty (0 bytes)"
pass "CodeResources seal resource verified ($(stat -f '%z' "$CODE_RESOURCES") bytes)"

# Verify entire app bundle signature deep and strict
codesign --verify --deep --strict --verbose=2 "$APP_DIR" || fail "codesign --verify --deep --strict failed on $APP_DIR"
pass "codesign deep strict verification passed for Nebulae.app"

# Verify nested transmission-daemon helper
TD_BIN="$APP_DIR/Contents/Resources/resources/engine/transmission/transmission-daemon"
[[ -f "$TD_BIN" ]] || fail "Missing nested transmission-daemon helper at $TD_BIN"
codesign --verify --verbose=2 "$TD_BIN" || fail "codesign verification failed on transmission-daemon"
pass "transmission-daemon nested code signature verified"

# Verify nested tailscaled helper
TS_BIN="$APP_DIR/Contents/Resources/resources/engine/tailscale/tailscaled"
[[ -f "$TS_BIN" ]] || fail "Missing nested tailscaled helper at $TS_BIN"
codesign --verify --verbose=2 "$TS_BIN" || fail "codesign verification failed on tailscaled"
pass "tailscaled nested code signature verified"

# Provenance: every Nebulae binary in the app and in the updater tarball must embed
# exactly <APPROVED_SHA>-clean, and the build record must satisfy rules (b)-(d).
PROV_BINS=()
while IFS= read -r -d '' f; do PROV_BINS+=("$f"); done < <(find "$APP_DIR/Contents/MacOS" -maxdepth 1 -type f -print0)
[[ "${#PROV_BINS[@]}" -gt 0 ]] || fail "No executables found in $APP_DIR/Contents/MacOS to check"
PROV_ARGS=()
if [[ "$CANDIDATE" -eq 1 ]]; then
    PROV_ARGS=(--candidate)
    if [[ -f "$UPDATER_PATH" ]]; then PROV_BINS+=("$UPDATER_PATH"); fi
    python3 "$SCRIPT_DIR/verify-release-provenance.py" "${PROV_ARGS[@]}" --sha "$APPROVED_SHA" --record "$BUILD_RECORD" \
        "${PROV_BINS[@]}" || fail "Candidate provenance check failed for $APPROVED_SHA"
    pass "Candidate provenance check passed for $APPROVED_SHA (NOT-A-RELEASE-ASSET)"
else
    [[ -f "$UPDATER_PATH" ]] || fail "Updater payload not found at $UPDATER_PATH"
    python3 "$SCRIPT_DIR/verify-release-provenance.py" --sha "$APPROVED_SHA" --record "$BUILD_RECORD" \
        "${PROV_BINS[@]}" "$UPDATER_PATH" || fail "Release provenance gate failed for $APPROVED_SHA"
    pass "Release provenance gate passed for $APPROVED_SHA"
fi

# Unmount cleanly
hdiutil detach "$MNT_DIR" -force >/dev/null 2>&1 || diskutil eject "$MNT_DIR" >/dev/null 2>&1 || true
DETACH_NEEDED=0
rm -rf "$MNT_DIR"
pass "DMG unmounted cleanly"

# -----------------------------------------------------------------------------
# Check 4: Verify Detached Updater Tarball and Minisign Signature
# -----------------------------------------------------------------------------
log "5. Verifying Detached Updater Tarball & Minisign Signature"
if [[ "$CANDIDATE" -eq 1 ]]; then
    printf "⚠️  CANDIDATE CHECK: skipping production-key updater signature verification (NOT-A-RELEASE-ASSET)\n"
elif [[ -f "$UPDATER_PATH" ]]; then
    [[ -s "$UPDATER_PATH" ]] || fail "Updater payload is empty: $UPDATER_PATH"
    [[ -f "$UPDATER_SIG_PATH" ]] || fail "Missing detached signature for updater: $UPDATER_SIG_PATH"

    (cd "$REPO_ROOT/src-tauri" && cargo run --quiet --features="ci-verify-payload-signature" --bin verify-payload-signature -- "$UPDATER_PATH" "$UPDATER_SIG_PATH") || \
        fail "Minisign cryptographic signature verification failed on $UPDATER_PATH"
    pass "Updater payload minisign signature cryptographically verified"
else
    fail "Updater payload not found at $UPDATER_PATH"
fi

printf "\n============================================================\n"
if [[ "$CANDIDATE" -eq 1 ]]; then
    printf "🧪 CANDIDATE CHECKS PASSED (NOT-A-RELEASE-ASSET: this is not a release gate)\n"
else
    printf "🎉 ALL POST-DELIVERY VERIFICATION GATE CHECKS PASSED (100%%)!\n"
fi
printf "============================================================\n"
