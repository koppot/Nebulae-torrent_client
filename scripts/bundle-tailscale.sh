#!/usr/bin/env bash
# Bundle PINNED tailscale binaries into src-tauri/resources/engine/tailscale.
#
# Usage: bundle-tailscale.sh <target-triple>
#   x86_64-unknown-linux-gnu | aarch64-apple-darwin | x86_64-apple-darwin
#   | x86_64-pc-windows-msvc
#
# Rules:
#  - Checksums are PINNED (official *.sha256 from pkgs.tailscale.com).
#  - Private temp dirs (mktemp), cleaned on exit; no shared /tmp names.
#  - The smoke test runs ONLY a same-architecture binary (never executes a
#    foreign-arch build).
#  - macOS: no official daemon tarball exists; build from the pinned tag
#    with go (setup-go on CI; clone/build failures are fatal).
set -euo pipefail

TS_VERSION="1.104.1"
TARGET="${1:?usage: bundle-tailscale.sh <target-triple>}"
DEST="src-tauri/resources/engine/tailscale"

# Official pinned checksums (pkgs.tailscale.com/stable/<file>.sha256)
SHA_LINUX_AMD64="108d1d96ecf410d305571e173516f27038f870919a9b89c914a167c6d33a4528"
# tailscale-setup-1.104.1-amd64.msi (the NSIS .exe payload is not
# plain-7z-extractable; the MSI administrative extract is reliable)
SHA_WIN_MSI="6da8bcdb0d45a214cae0e8a88c2987ad48dec134bf04dffb9c05f1354c02b0b4"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/nebulae-ts-bundle.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$DEST"

version_of() { "$1" --version 2>/dev/null | head -1 || "$1" version 2>/dev/null | head -1 || true; }

# Require a matching native binary before declaring success.
verify_native() {
    local exe="$1" arch="$2"
    [[ -x "$exe" ]] || { echo "ERROR: $exe missing after bundling"; exit 1; }
    case "$(uname -m)" in
        arm64|aarch64) NATIVE=arm64 ;;
        x86_64) NATIVE=amd64 ;;
    esac
    if [[ "$arch" == "$NATIVE" ]]; then
        version_of "$exe" | grep -q "$TS_VERSION" ||
            { echo "ERROR: bundled binary reports wrong version: $(version_of "$exe")"; exit 1; }
    else
        # Foreign-arch target: verify the file format instead of executing.
        file "$exe" | grep -qiE "ELF|PE32|Mach-O" ||
            { echo "ERROR: $exe is not a valid executable for the target"; exit 1; }
    fi
}

case "$TARGET" in
  x86_64-unknown-linux-gnu)
    A="tailscale_${TS_VERSION}_amd64.tgz"; D="tailscale_${TS_VERSION}_amd64"
    curl -fsSL "https://pkgs.tailscale.com/stable/${A}" -o "$TMP/ts.tgz"
    echo "${SHA_LINUX_AMD64}  $TMP/ts.tgz" | sha256sum -c - ||
        { echo "ERROR: linux tarball checksum mismatch"; exit 1; }
    tar xzf "$TMP/ts.tgz" -C "$TMP"
    cp "$TMP/$D/tailscale" "$TMP/$D/tailscaled" "$DEST/"
    verify_native "$DEST/tailscaled" amd64 ;;

  aarch64-apple-darwin|x86_64-apple-darwin)
    [[ $TARGET == x86_64-* ]] && GOARCH=amd64 || GOARCH=arm64
    # Build from the pinned tag; clone/build failures are FATAL.
    SRC="$TMP/tailscale-src"
    git clone -q --depth 1 --branch "v${TS_VERSION}" \
        https://github.com/tailscale/tailscale.git "$SRC"
    ( cd "$SRC" \
      && CGO_ENABLED=0 GOOS=darwin GOARCH=${GOARCH} go build -trimpath -o "$TMP/tailscaled" ./cmd/tailscaled \
      && CGO_ENABLED=0 GOOS=darwin GOARCH=${GOARCH} go build -trimpath -o "$TMP/tailscale-cli" ./cmd/tailscale )
    cp "$TMP/tailscaled" "$DEST/tailscaled"
    cp "$TMP/tailscale-cli" "$DEST/tailscale"
    # Go's linker ad-hoc-signs arm64 Mach-O (mandatory since macOS 11) but
    # NOT x86_64, so on the Intel runner the two binaries arrive unsigned and
    # verify-macos-app.sh refuses them (run 46275671928). Re-sign ONLY the
    # x86_64 builds: on arm64 the Go linker's own ad-hoc signature IS the
    # signature the accepted baseline dmg carries, and re-signing here
    # replaced it with a codesign-issued one (121 KB signature difference
    # plus a __LINKEDIT vmsize residue), which the arm64 baseline-diff gate
    # correctly refuses for the tailscale CLI (measured 2026-11-29,
    # scratch/round18-measure; the stripped payloads are byte-identical).
    # Plain `codesign -dv` reports every Apple Mach-O either way.
    if [[ $TARGET == x86_64-apple-darwin ]]; then
        codesign --force --sign - "$DEST/tailscaled"
        codesign --force --sign - "$DEST/tailscale"
    fi
    verify_native "$DEST/tailscaled" "$GOARCH" ;;

  x86_64-pc-windows-msvc)
    A="tailscale-setup-${TS_VERSION}-amd64.msi"
    curl -fsSL "https://pkgs.tailscale.com/stable/${A}" -o "$TMP/ts.msi"
    echo "${SHA_WIN_MSI}  $TMP/ts.msi" | sha256sum -c - ||
        { echo "ERROR: windows MSI checksum mismatch"; exit 1; }
    # Administrative extract (no install): msiexec /a recreates the MSI's
    # layout under TARGETDIR; find copes with either a flat or nested one.
    MSI_WIN=$(cygpath -w "$TMP/ts.msi")
    OUT_WIN=$(cygpath -w "$TMP/msi")
    powershell.exe -NoProfile -Command \
        "Start-Process msiexec.exe -ArgumentList '/a','$MSI_WIN','/qn','TARGETDIR=$OUT_WIN' -Wait" ||
        { echo "ERROR: msiexec administrative extract failed"; exit 1; }
    find "$TMP/msi" -iname "tailscaled.exe" -exec cp {} "$DEST/" \;
    find "$TMP/msi" -iname "tailscale.exe"  -exec cp {} "$DEST/" \;
    [[ -f "$DEST/tailscaled.exe" && -f "$DEST/tailscale.exe" ]] ||
        { echo "ERROR: tailscaled.exe/tailscale.exe not found in the MSI payload"; exit 1; }
    verify_native "$DEST/tailscaled.exe" amd64 ;;

  *) echo "ERROR: unsupported target: $TARGET"; exit 1 ;;
esac

echo "Bundled tailscale ${TS_VERSION} for ${TARGET} into $DEST"
ls -la "$DEST"
