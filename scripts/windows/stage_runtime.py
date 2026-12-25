#!/usr/bin/env python3
"""Stage the Windows x64 runtime tree from the pinned inputs of inputs.lock.json.

Produces the directory that becomes `{install dir}\\resources` plus, when --exe is
given, the app executables, and proves before anything is bundled:

- every PE import resolves inside the tree or against Windows itself
  (scripts/windows/pe_audit.py, layout "nebulae");
- the Visual C++ runtime the Transmission daemon needs sits next to it
  (extracted from the pinned VC_redist.x64.exe, never executed);
- a patched VLC overlay really carries the three Nebulae libVLC entry points,
  and a stock staging provably does not;
- licence texts of every bundled component are present;
- a build manifest with the SHA-256 of every staged file is written.

The WebView2 offline installer is an installer-time input, not part of this
tree; the candidate workflow pre-seeds it for the bundler from the same lock.

    stage_runtime.py --cache DIR --out DIR [--patched-vlc DIR] [--require-patched]
                     [--exe FILE ...] [--manifest PATH] [--cab-tool PATH]
                     [--offline] [--no-audit]

Nothing outside --out (and the cache when not --offline) is written.
"""
from __future__ import annotations

import argparse
import contextlib
import datetime
import hashlib
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fetch_inputs  # noqa: E402
import msi_reader  # noqa: E402
import pe_audit  # noqa: E402

VLC_PREFIX = "vlc-3.0.23/"
# Parts of the official win64 zip the app never loads: the msi wrapper bits,
# the skins2 interface assets, the ActiveX and Netscape plugins and the two
# stand-alone executables. The plugin tree itself is left untouched.
VLC_DENY_DIRS = ("msi/", "skins/")
VLC_DENY_FILES = {"axvlc.dll", "npvlc.dll", "vlc.exe", "vlc-cache-gen.exe", "vlc.ico"}

REQUIRED_BD_JARS = (
    "libbluray-j2se-1.5.0.jar",
    "libbluray-awt-j2se-1.5.0.jar",
)
FORBIDDEN_BD_JARS = (
    "libbluray-j2se-1.4.0.jar",
    "libbluray-awt-j2se-1.4.0.jar",
)
CUSTOM_EXPORTS = (
    "libvlc_media_player_navigate_menu",
    "libvlc_media_player_get_bluray_menu_open",
    "libvlc_media_player_get_bluray_playlist_id",
)

# Task 5: files the 0.2.8 baseline shipped that exist in neither the official
# stock zip nor the modified VLC tree (measured: absent from both current
# inputs; present in the published 0.2.8 installer). Frozen in
# inputs/vlc-baseline-extras/ with SHA-256 pins re-verified at staging time.
VLC_BASELINE_EXTRAS = {
    "libssp-0.dll": "adb36d5586464b3728ca066e92f41a9b2419f2a99a044b50e6e8a5da45414a84",
    "plugins/codec/liba52_plugin.dll": "c445468770cc6a2586fe0238904e636c9b650e9d74cf6b45cb4b5a1f99806085",
    "plugins/codec/libdca_plugin.dll": "bbfef63caef5c52fa51a0596f9a1224cb4a350d8f62e4de3d2e0f0af9a38c9b4",
    "plugins/codec/liblibmpeg2_plugin.dll": "e9570d70f64f954a7df0b80d99116142d512f0e2ff7f799021fd8001a8b14c91",
}
BASELINE_EXTRAS_DIR = Path(__file__).resolve().parent / "inputs" / "vlc-baseline-extras"

# The Direct3D 11 video output is the one stock VLC plugin Nebulae replaces: the stock one converts
# PQ/HLG with a Hable curve scaled for 10000 cd/m2, which leaves UHD material far too dark on an SDR
# display. The replacement is built reproducibly by build-d3d11-plugin.sh from
# patches/vlc-3.0.23/d3d11-hdr-sdr-tonemap.patch; its SHA-256 is pinned in d3d11-plugin.lock.json.
D3D11_PLUGIN_REL = "plugins/video_output/libdirect3d11_plugin.dll"
D3D11_PLUGIN_LOCK = Path(__file__).resolve().parent / "d3d11-plugin.lock.json"
D3D11_PLUGIN_MARKER = b"HDR to SDR tone mapping:"

MAXMIND_METADATA_MARKER = b"\xab\xcd\xefMaxMind.com"

# Pinned SHA-256 digests for current validated MaxMind databases (SPEC-WIN-VLC-0.2.4-REV1).
# Any future legitimate database update must update this pin explicitly in a reviewed commit.
PINNED_GEO_HASHES = {
    "GeoLite2-Country.mmdb": "54e327d9fe9214e568c5b8f8ce97a7f7e7087b7de10b0560640417695d153797",
    "GeoLite2-ASN.mmdb": "ab93d4ebe5287ab9a459bcd67f3d5b358e261666c16fd246543c8ba771a78bf4",
}


def validate_mmdb_format(path: Path, expected_type: str) -> str:
    """Validates that path is a valid MaxMind DB (.mmdb) file and returns its SHA-256 hex digest.

    Per MaxMind DB format specification v2:
    - Minimum valid size is at least 16 KiB.
    - Metadata section begins with the 14-byte marker b'\\xab\\xcd\\xefMaxMind.com' in the last 128 KiB.
    - Metadata must contain the expected database type string.
    """
    try:
        data = path.read_bytes()
    except OSError as exc:
        fail(f"cannot read GeoLite2 database {path.name}: {exc}")

    if len(data) < 16384:
        fail(f"GeoLite2 database {path.name} is too small to be a valid MMDB file ({len(data)} bytes, minimum 16 KiB)")

    search_window = data[-131072:] if len(data) > 131072 else data
    pos = search_window.rfind(MAXMIND_METADATA_MARKER)
    if pos == -1:
        fail(f"GeoLite2 database {path.name} is corrupt or not an MMDB file: MaxMind metadata marker not found")

    metadata = search_window[pos + len(MAXMIND_METADATA_MARKER):]
    if expected_type.encode("utf-8") not in metadata:
        fail(f"GeoLite2 database {path.name} metadata does not declare expected database type '{expected_type}'")

    return hashlib.sha256(data).hexdigest()

TRANSMISSION_FILES = (
    "transmission-daemon.exe",
    "libcrypto-3-x64.dll",
    "libssl-3-x64.dll",
    "libcurl.dll",
    "zlib.dll",
)
TAILSCALE_FILES = ("tailscale.exe", "tailscaled.exe")

# App-local Visual C++ runtime placed next to the Transmission daemon. Names
# inside the redistributable's payload cab carry an "_amd64" suffix.
VCRT_DLLS = (
    "concrt140.dll", "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll",
    "msvcp140_atomic_wait.dll", "msvcp140_codecvt_ids.dll", "vcamp140.dll",
    "vccorlib140.dll", "vcomp140.dll", "vcruntime140.dll", "vcruntime140_1.dll",
    "vcruntime140_threads.dll",
)


class StageError(RuntimeError):
    pass


def fail(msg: str) -> None:
    raise StageError(msg)


def sha256_file(path: Path) -> str:
    return fetch_inputs.sha256_file(path)


class Recorder:
    """Every file written under the staging root, with provenance."""

    def __init__(self, root: Path):
        self.root = root
        self.files: list[dict] = []
        self.seen: set[str] = set()

    def rel(self, path: Path) -> str:
        return path.relative_to(self.root).as_posix()

    def add(self, path: Path, source: str) -> None:
        rel = self.rel(path)
        if rel in self.seen:
            fail(f"{rel}: staged twice")
        self.seen.add(rel)
        self.files.append({
            "path": rel,
            "sha256": sha256_file(path),
            "bytes": path.stat().st_size,
            "source": source,
        })

    def copy(self, src: Path, dst: Path, source: str) -> None:
        if dst.exists():
            fail(f"{self.rel(dst)}: already exists")
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dst)
        self.add(dst, source)

    def replace(self, src: Path, dst: Path, source: str) -> None:
        """Overwrite a previously staged file (patched overlay over stock tree)."""
        if not dst.exists():
            fail(f"{self.rel(dst)}: replace target does not exist")
        shutil.copyfile(src, dst)
        rel = self.rel(dst)
        # Clear the seen-set first or add() fails with "staged twice".
        self.seen.discard(rel)
        self.files = [f for f in self.files if f["path"] != rel]
        self.add(dst, source)

    def write(self, rel: str, data: bytes, source: str) -> Path:
        dst = self.root / msi_reader.safe_rel(rel)
        if dst.exists():
            fail(f"{rel}: already exists")
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_bytes(data)
        self.add(dst, source)
        return dst


# --- safe archive extraction --------------------------------------------------

def _check_member_name(name: str) -> PurePosixPath:
    p = PurePosixPath(name)
    if (p.is_absolute() or ".." in p.parts or "\\" in name or any(":" in part for part in p.parts)):
        fail(f"archive member {name!r} has an unsafe path")
    return p


def extract_zip(zip_path: Path, dest: Path, strip_prefix: str, rec: Recorder, source: str,
                deny_dirs: tuple[str, ...] = (), deny_files: frozenset[str] | set = frozenset(),
                deny_basenames: frozenset[str] | set = frozenset()) -> int:
    """Extract members under STRIP_PREFIX into DEST. Returns the file count."""
    count = 0
    with zipfile.ZipFile(zip_path) as zf:
        for info in zf.infolist():
            if info.is_dir():
                continue
            if (info.external_attr >> 16) & 0o170000 == 0o120000:
                fail(f"{zip_path.name}: symlink member {info.filename!r} is not allowed")
            raw_name = getattr(info, "orig_filename", info.filename)
            rel = _check_member_name(raw_name)
            if not str(rel).startswith(strip_prefix):
                continue
            sub = str(rel)[len(strip_prefix):]
            if not sub or sub.startswith(deny_dirs):
                continue
            if "/" not in sub and sub in deny_files:  # top-level files only
                continue
            if sub.rsplit("/", 1)[-1] in deny_basenames:  # forbidden jars at any depth
                continue
            target = dest / sub
            target.parent.mkdir(parents=True, exist_ok=True)
            with zf.open(info) as fin, open(target, "wb") as fout:
                shutil.copyfileobj(fin, fout, 1 << 20)
            rec.add(target, source)
            count += 1
    return count


def extract_tar_members(tar_path: Path, wanted: dict[str, str], rec: Recorder, source: str) -> None:
    """Copy selected members of a tarball to recorded files.

    WANTED maps a member suffix ('vlc-3.0.23/COPYING') to the staged relative path.
    """
    remaining = dict(wanted)
    with tarfile.open(tar_path) as tf:
        for member in tf:
            if not member.isfile():
                continue
            rel = str(_check_member_name(member.name))
            for suffix, dest_rel in list(remaining.items()):
                if rel == suffix or rel.endswith("/" + suffix):
                    f = tf.extractfile(member)
                    assert f is not None
                    rec.write(dest_rel, f.read(), source)
                    del remaining[suffix]
                    break
    if remaining:
        fail(f"{tar_path.name}: members not found: {', '.join(sorted(remaining))}")


# --- component staging ---------------------------------------------------------

def _vlc_provenance(patched: Path) -> str:
    for name in ("patched-vlc-manifest.json", "build-manifest.json", "vlc-manifest.json"):
        note = patched / name
        if note.is_file():
            try:
                meta = json.loads(note.read_text(encoding="utf-8"))
                patches = meta.get("patches", [])
                p_str = ", ".join(patches) if isinstance(patches, list) else str(patches)
                return (f"complete-modified-build: VLC {meta.get('vlc_version', '?')} + patches "
                        f"{p_str} ({meta.get('toolchain', 'toolchain unknown')})")
            except (json.JSONDecodeError, OSError):
                pass
    return f"custom-build from {patched} (provenance manifest incomplete)"


def check_d3d11_plugin(root: Path, lock_path: Path | None = None) -> str:
    """Prove that `root` carries the Nebulae HDR-to-SDR Direct3D 11 plugin, not the stock one."""
    lock_path = lock_path or D3D11_PLUGIN_LOCK
    try:
        lock = json.loads(lock_path.read_text(encoding="utf-8"))
        want, stock = lock["sha256"].lower(), lock["stock_sha256"].lower()
    except (OSError, ValueError, KeyError) as exc:
        fail(f"cannot read the pinned Direct3D 11 plugin lock {lock_path}: {exc}")
    plugin = root / D3D11_PLUGIN_REL
    if not plugin.is_file():
        fail(f"modified VLC runtime tree at {root} lacks {D3D11_PLUGIN_REL}")
    data = plugin.read_bytes()
    got = hashlib.sha256(data).hexdigest()
    if got == stock:
        fail(f"{D3D11_PLUGIN_REL} is the stock VLC 3.0.23 Direct3D 11 plugin: UHD/HDR video would render "
             f"washed out on SDR displays. Stage the plugin built by scripts/windows/build-d3d11-plugin.sh.")
    if pe_audit.parse_pe(data).machine != 0x8664:
        fail(f"{D3D11_PLUGIN_REL} is not x64 architecture")
    if D3D11_PLUGIN_MARKER not in data:
        fail(f"{D3D11_PLUGIN_REL} lacks the HDR-to-SDR tone mapping code ({D3D11_PLUGIN_MARKER.decode()!r} not found)")
    if got != want:
        fail(f"{D3D11_PLUGIN_REL} sha256 {got} differs from the pinned build {want} "
             f"(rebuild with build-d3d11-plugin.sh, then update d3d11-plugin.lock.json in the same reviewed commit)")
    return got


def stage_vlc(cache: Path, inputs: dict, rec: Recorder, patched: Path | None,
              patches_dir: Path | None, require_modified: bool = False,
              experimental_bdj_jars_in_plugins_access: bool = False) -> bool:
    dest = rec.root / "resources" / "vlc"

    if patched is None:
        if require_modified:
            fail("--require-patched / --require-modified: complete modified VLC runtime tree must be "
                 "provided via --modified-vlc / --patched-vlc; stock VLC runtime substitution is strictly prohibited.")
        # Stock staging fallback for offline/test builds only
        src = fetch_inputs.ensure("vlc-win64", inputs["vlc-win64"], cache)
        n = extract_zip(src, dest, VLC_PREFIX, rec, "vlc-3.0.23-win64.zip (official, SHA-256 pinned)",
                        VLC_DENY_DIRS, VLC_DENY_FILES)
        if n < 500:
            fail(f"suspiciously few VLC files staged: {n}")
        for need in ("libvlc.dll", "libvlccore.dll", "plugins/access/liblibbluray_plugin.dll", "COPYING.txt"):
            if not (dest / need).is_file():
                fail(f"staged VLC tree lacks {need}")
        return False

    if not patched.is_dir():
        fail(f"modified VLC runtime tree {patched} is not a directory")

    # A complete modified VLC tree MUST include libvlccore.dll.
    # A 2-DLL overlay lacking libvlccore.dll is strictly rejected.
    if not (patched / "libvlccore.dll").is_file():
        fail(f"partial overlay rejected at {patched}: stock VLC substitution is prohibited. "
             f"The modified runtime tree must include libvlccore.dll alongside libvlc.dll.")

    if not (patched / "libvlc.dll").is_file():
        fail(f"modified VLC runtime tree at {patched} lacks libvlc.dll")

    # Locate liblibbluray_plugin.dll
    lb_plugin = patched / "plugins" / "access" / "liblibbluray_plugin.dll"
    if not lb_plugin.is_file():
        lb_plugin = patched / "liblibbluray_plugin.dll"
        if not lb_plugin.is_file():
            fail(f"modified VLC runtime tree at {patched} lacks liblibbluray_plugin.dll")

    # Validate provenance manifest in require_modified mode
    prov_file = None
    for name in ("patched-vlc-manifest.json", "build-manifest.json", "vlc-manifest.json"):
        if (patched / name).is_file():
            prov_file = patched / name
            break
    if prov_file is None:
        if require_modified:
            fail(f"modified VLC runtime tree at {patched} lacks build provenance manifest (patched-vlc-manifest.json)")
    else:
        try:
            p_data = json.loads(prov_file.read_text(encoding="utf-8"))
            patches_list = p_data.get("patches", [])
            if require_modified and not patches_list:
                fail(f"{prov_file.name} does not record applied patches; build evidence incomplete")
        except json.JSONDecodeError as exc:
            fail(f"{prov_file.name} is not valid JSON: {exc}")

    # Check for forbidden stock jars anywhere in patched tree
    for jar in FORBIDDEN_BD_JARS:
        matches = list(patched.rglob(jar))
        if matches:
            fail(f"modified VLC runtime tree contains forbidden stock BD-J jar: {matches[0].name}")

    # Check that required 1.5.0 jars are present and are valid zip/jar archives
    jar_missing = []
    for jar in REQUIRED_BD_JARS:
        jar_path = patched / "plugins" / "access" / jar if (patched / "plugins" / "access" / jar).is_file() else patched / jar
        if not jar_path.is_file():
            jar_missing.append(jar)
        elif not zipfile.is_zipfile(jar_path):
            fail(f"BD-J jar {jar_path.name} in modified runtime tree is corrupt or not a valid jar/zip archive")
    if jar_missing:
        fail(f"modified VLC runtime tree lacks required BD-J 1.5.0 jar(s): {', '.join(jar_missing)}")

    # Verify custom exports on libvlc.dll
    libvlc_pe = pe_audit.parse_pe((patched / "libvlc.dll").read_bytes())
    if libvlc_pe.machine != 0x8664:
        fail(f"libvlc.dll in {patched} is not x64 architecture (machine {libvlc_pe.machine:#x})")
    missing_custom = [s for s in CUSTOM_EXPORTS if s not in libvlc_pe.exports]
    if missing_custom:
        fail(f"libvlc.dll in {patched} lacks required custom export(s): {missing_custom}")

    # Verify libvlccore.dll architecture
    core_pe = pe_audit.parse_pe((patched / "libvlccore.dll").read_bytes())
    if core_pe.machine != 0x8664:
        fail(f"libvlccore.dll in {patched} is not x64 architecture (machine {core_pe.machine:#x})")

    # Stage the complete modified tree
    provenance = _vlc_provenance(patched)
    dest.mkdir(parents=True, exist_ok=True)

    # Task 1: clean installs of rev2/rev3 missed 224 stock files because only
    # the modified tree was staged. Stage the complete official stock tree
    # first, then overlay the modified build on top of it. The 1.4.0 BD-J jars
    # are filtered at any depth so the stock pair cannot survive next to the
    # 1.5.0 pair. Measured on the pinned zip: 570 files staged after filtering.
    stock = fetch_inputs.ensure("vlc-win64", inputs["vlc-win64"], cache)
    n_stock = extract_zip(stock, dest, VLC_PREFIX, rec,
                          "vlc-3.0.23-win64.zip (official, SHA-256 pinned)",
                          VLC_DENY_DIRS, VLC_DENY_FILES,
                          deny_basenames=FORBIDDEN_BD_JARS)
    if n_stock < 560:
        fail(f"suspiciously few stock VLC files staged: {n_stock}")

    has_plugins_dir = (patched / "plugins").is_dir()
    if require_modified:
        if not has_plugins_dir:
            fail(f"modified VLC runtime tree at {patched} lacks a plugins directory; a complete plugin suite is required for release")
        plugin_dlls = list((patched / "plugins").rglob("*.dll"))
        if len(plugin_dlls) < 10:
            fail(f"modified VLC plugins directory at {patched / 'plugins'} contains only {len(plugin_dlls)} plugin DLLs; "
                 f"expected complete VLC plugin suite (at least 10 plugin DLLs across categories). A partial overlay is prohibited.")
        for req_cat in ("access", "video_output"):
            if not (patched / "plugins" / req_cat).is_dir():
                fail(f"modified VLC plugins directory lacks required plugin category '{req_cat}/'")
        check_d3d11_plugin(patched)

    if has_plugins_dir:
        for f in sorted(patched.rglob("*")):
            if f.is_file():
                rel = f.relative_to(patched)
                if rel.name in ("patched-vlc-manifest.json", "build-manifest.json"):
                    continue
                if rel.name in VLC_DENY_FILES:
                    continue
                target = dest / rel
                if target.exists():
                    rec.replace(f, target, provenance)
                else:
                    rec.copy(f, target, provenance)
        if experimental_bdj_jars_in_plugins_access:
            access_dir = dest / "plugins" / "access"
            exp_prov = f"{provenance} [EXPERIMENT-NOT-FOR-RELEASE: bdj jars in plugins/access]"
            for jar in REQUIRED_BD_JARS:
                dst_jar = access_dir / jar
                if not dst_jar.is_file():
                    src_jar = (
                        patched / "plugins" / "access" / jar
                        if (patched / "plugins" / "access" / jar).is_file()
                        else patched / jar
                    )
                    if not src_jar.is_file():
                        fail(f"EXPERIMENT-NOT-FOR-RELEASE: required BD-J jar '{jar}' not found in {patched}")
                    rec.copy(src_jar, dst_jar, exp_prov)
    else:
        # Structured single-directory modified packaging: the stock tree now
        # exists under dest, so these three files are replaces, not copies.
        rec.replace(patched / "libvlc.dll", dest / "libvlc.dll", provenance)
        rec.replace(patched / "libvlccore.dll", dest / "libvlccore.dll", provenance)
        access_dir = dest / "plugins" / "access"
        rec.replace(lb_plugin, access_dir / "liblibbluray_plugin.dll", provenance)
        for jar in REQUIRED_BD_JARS:
            jar_src = patched / "plugins" / "access" / jar if (patched / "plugins" / "access" / jar).is_file() else patched / jar
            rec.copy(jar_src, access_dir / jar, provenance)

    # Gate: the modified bluray plugin must have survived the overlay — a
    # stock plugin staged by the stock tree and never replaced must fail here.
    staged_plugin = dest / "plugins" / "access" / "liblibbluray_plugin.dll"
    if not staged_plugin.is_file():
        fail("staged tree has no liblibbluray_plugin.dll after overlay")
    plugin_recs = [f for f in rec.files if f["path"] == rec.rel(staged_plugin)]
    if not plugin_recs or plugin_recs[-1]["source"] != provenance:
        fail(f"staged bluray plugin did not come from the modified overlay "
             f"(recorded source: {plugin_recs[-1]['source'] if plugin_recs else 'none'})")

    # Gate: the staged d3d11 plugin must be the accepted UHD fix (the lock
    # pins e1be02cd...9993, 401,920 B) — a future stock-extract order change
    # must not be able to reintroduce the stock plugin.
    check_d3d11_plugin(dest)

    # Task 5 (user instruction): restore the files 0.2.8 shipped that exist in
    # neither the stock zip nor the modified VLC tree. They are frozen in this
    # repository (inputs/vlc-baseline-extras/) with SHA-256 pins taken from
    # the published 0.2.8 installer baseline.
    for extra_rel, extra_hash in sorted(VLC_BASELINE_EXTRAS.items()):
        src = BASELINE_EXTRAS_DIR / Path(extra_rel).name
        if not src.is_file():
            fail(f"frozen 0.2.8 baseline input missing: {src}")
        got = sha256_file(src)
        if got != extra_hash:
            fail(f"frozen 0.2.8 baseline input {src.name} failed its SHA-256 pin: {got}")
        target = dest / extra_rel
        if target.exists():
            rec.replace(src, target, "0.2.8 baseline frozen input (repo-pinned)")
        else:
            rec.copy(src, target, "0.2.8 baseline frozen input (repo-pinned)")

    if patches_dir and patches_dir.is_dir():
        lic = rec.root / "resources" / "licenses" / "vlc-3.0.23" / "patches"
        for patch in sorted(patches_dir.glob("*.patch")):
            rec.copy(patch, lic / patch.name, "Nebulae patch (this repository)")
        readme = patches_dir / "README.md"
        if readme.is_file():
            rec.copy(readme, lic / readme.name, "Nebulae patch (this repository)")
    return True


DEFAULT_JRE_INPUT = "temurin-jre-21013"


def stage_jre(cache: Path, inputs: dict, rec: Recorder, input_name: str = DEFAULT_JRE_INPUT) -> None:
    # A12: the JRE is a switchable frozen input. The default is
    # temurin-jre-21013 (21.0.13+9, byte-identical to the JRE the published
    # 0.2.7 installer shipped; user-approved 2026-11-26). The 0.2.8 baseline
    # 21.0.12+8 stays available as the fallback temurin-jre and is only staged
    # when the build names it explicitly. Anything else is refused, so a typo
    # can never silently change the Java runtime.
    if input_name != "temurin-jre" and not input_name.startswith("temurin-jre-"):
        fail(f"refusing JRE input '{input_name}': only temurin-jre* inputs are staged")
    entry = inputs.get(input_name)
    if entry is None:
        known = ", ".join(sorted(k for k in inputs if k.startswith("temurin-jre")))
        fail(f"unknown JRE input '{input_name}' (known temurin-jre* inputs: {known})")
    version = entry.get("version", "unknown")
    src = fetch_inputs.ensure(input_name, entry, cache)
    dest = rec.root / "resources" / "jre"
    with zipfile.ZipFile(src) as zf:
        tops = {PurePosixPath(n).parts[0] for n in zf.namelist() if not n.endswith("/")}
    if len(tops) != 1:
        fail(f"Temurin zip has {len(tops)} top-level entries, expected exactly one")
    n = extract_zip(src, dest, next(iter(tops)) + "/", rec,
                    f"Eclipse Temurin JRE {version} (official, SHA-256 pinned)")
    for need in ("bin/java.exe", "bin/server/jvm.dll", "NOTICE", "legal", "release"):
        if not (dest / need).exists():
            fail(f"staged JRE lacks {need}")
    if n < 250:
        fail(f"suspiciously few JRE files staged: {n}")


@contextlib.contextmanager
def _scratch_dir(prefix: str):
    """Temp dir whose cleanup never fails a finished stage: on Windows a virus
    scanner or indexer can hold an extracted file for a moment, and
    TemporaryDirectory then raises PermissionError on exit (ignore_cleanup_errors
    needs Python 3.10)."""
    path = tempfile.mkdtemp(prefix=prefix)
    try:
        yield path
    finally:
        shutil.rmtree(path, ignore_errors=True)


def stage_transmission(cache: Path, inputs: dict, rec: Recorder, cab_tool: list[str]) -> None:
    src = fetch_inputs.ensure("transmission-msi", inputs["transmission-msi"], cache)
    dest = rec.root / "resources" / "engine" / "transmission"
    with _scratch_dir("nebulae-msi-") as tmp:
        msi_reader.extract_msi(src, Path(tmp), cab_tool)
        base = Path(tmp) / "Transmission"
        for name in TRANSMISSION_FILES:
            if not (base / name).is_file():
                fail(f"{name} not found in the Transmission MSI")
            rec.copy(base / name, dest / name,
                     "transmission-4.1.3-x64.msi (official, SHA-256 pinned)")


FROZEN_DAEMON_SHA256 = "26b644d7fb5310ab74a358944f76e6dbe847d224b6df633e20b6ba591bd80795"
DAEMON_PATCH_MARKERS = (b"NEBULAE_INTEREST_KEEPALIVE", b"TRANSMISSION_PEER_ID_PREFIX",
                        b"TRANSMISSION_PEER_ID_SUFFIX", b"TRANSMISSION_USER_AGENT")


def stage_frozen_daemon(daemon: Path, rec: Recorder) -> None:
    # The MSI carries the STOCK daemon (the rev2/rev3 regression). The release
    # daemon is the frozen, patched 0.2.8 build; it replaces the MSI copy only
    # when its SHA-256 matches the pin and all four patch markers are present.
    if not daemon.is_file():
        fail(f"--frozen-daemon {daemon} not found")
    got = hashlib.sha256(daemon.read_bytes()).hexdigest()
    if got != FROZEN_DAEMON_SHA256:
        fail(f"frozen daemon {daemon} SHA-256 {got} does not match the pin {FROZEN_DAEMON_SHA256}")
    blob = daemon.read_bytes()
    missing = [m.decode() for m in DAEMON_PATCH_MARKERS if m not in blob]
    if missing:
        fail(f"frozen daemon is missing Nebulae patch markers: {missing}")
    target = rec.root / "resources" / "engine" / "transmission" / "transmission-daemon.exe"
    rec.replace(daemon, target, "transmission-daemon-patched-0.2.8.exe (frozen, SHA-256 pinned, 4 patch markers verified)")


def stage_tailscale(cache: Path, inputs: dict, rec: Recorder, cab_tool: list[str]) -> None:
    src = fetch_inputs.ensure("tailscale-msi", inputs["tailscale-msi"], cache)
    dest = rec.root / "resources" / "engine" / "tailscale"
    with _scratch_dir("nebulae-msi-") as tmp:
        msi_reader.extract_msi(src, Path(tmp), cab_tool)
        base = Path(tmp) / "Tailscale"
        for name in TAILSCALE_FILES:
            if not (base / name).is_file():
                fail(f"{name} not found in the Tailscale MSI")
            rec.copy(base / name, dest / name,
                     "tailscale-setup-1.104.1-amd64.msi (official, SHA-256 pinned)")


# --- Visual C++ runtime --------------------------------------------------------

def _find_cabs(data: bytes) -> list[tuple[int, int]]:
    """(offset, size) of every plausible cabinet inside a Burn bundle .exe."""
    out = []
    pos = 0
    while True:
        pos = data.find(b"MSCF", pos)
        if pos < 0:
            return out
        if pos + 36 <= len(data):
            (_sig, _r1, size, _r2, _coff, _r3,
             minor, major, _nfolders, _nfiles) = struct.unpack_from("<IIIIIIBBHH", data, pos)
            if (major, minor) == (1, 3) and 44 < size <= len(data) - pos:
                out.append((pos, size))
        pos += 4


def stage_vcredist(cache: Path, inputs: dict, rec: Recorder, cab_tool: list[str]) -> None:
    src = fetch_inputs.ensure("vc-redist-x64", inputs["vc-redist-x64"], cache)
    dest = rec.root / "resources" / "engine" / "transmission"
    cabs = _find_cabs(src.read_bytes())
    if len(cabs) < 2:
        fail(f"VC_redist.x64.exe: expected at least 2 embedded cabinets, found {len(cabs)}")
    source = "VC_redist.x64.exe 14.44.35211.0 (official, SHA-256 pinned; extracted, never executed)"
    license_done = False
    runtime_done = False
    with _scratch_dir("nebulae-vcrt-") as tmp_s:
        tmp = Path(tmp_s)
        # The Burn bundle nests its payload cabs: the outer cabs hold the UX
        # files (the licence text) and numbered payload files, one of which is
        # itself the cab with the runtime DLLs. Walk a worklist, depth-limited.
        worklist: list[tuple[Path, int]] = []
        for i, (off, size) in enumerate(cabs):
            cab = tmp / f"attached-{i}.cab"
            with open(src, "rb") as fh:
                fh.seek(off)
                cab.write_bytes(fh.read(size))
            worklist.append((cab, 0))
        seen: set[int] = set()
        n = 0
        while worklist and not (runtime_done and license_done):
            cab, depth = worklist.pop(0)
            digest = hash(cab.stat().st_size)
            if digest in seen or depth > 3:
                continue
            seen.add(digest)
            out = tmp / f"cab-{n}"
            n += 1
            try:
                msi_reader.extract_cab(cab, out, cab_tool)
            except msi_reader.MsiError:
                continue  # not a plain cabinet payload; try the next one
            entries = {p.name: p for p in out.iterdir() if p.is_file()}
            if "vcruntime140.dll_amd64" in entries and not runtime_done:
                missing = [d for d in VCRT_DLLS if d + "_amd64" not in entries]
                if missing:
                    fail(f"VC runtime payload cab lacks: {', '.join(missing)}")
                for name in VCRT_DLLS:
                    target = dest / name
                    rec.copy(entries[name + "_amd64"], target, source)
                    if pe_audit.parse_pe(target.read_bytes()).arch != "x64":
                        fail(f"{name}: not an x64 PE")
                runtime_done = True
                continue
            for p in entries.values():
                head = p.read_bytes()[:65536]
                if (not license_done and head.startswith(b"{\\rtf")
                        and b"MICROSOFT SOFTWARE LICENSE TERMS" in head and b"VISUAL C++" in head.upper()):
                    rec.copy(p, rec.root / "resources" / "licenses" / "microsoft-vc-redist-license.rtf", source)
                    license_done = True
                elif head.startswith(b"MSCF"):
                    worklist.append((p, depth + 1))
    if not runtime_done:
        fail("no cabinet with the x64 VC runtime DLLs was found inside VC_redist.x64.exe")
    if not license_done:
        fail("the Microsoft software licence text was not found inside VC_redist.x64.exe")


# --- licences ------------------------------------------------------------------

LICENSE_README = """\
Nebulae for Windows - third-party licences
==========================================

Every directory here holds the licence text of one bundled component, copied
from the pinned, hash-verified upstream input named in build-manifest.json
(one level up). The index of components, versions, upstream projects and
licence identifiers is THIRD-PARTY-NOTICES.md at
https://github.com/koppot/Nebulae-torrent_client (and docs/windows in the
source tree of this build).

- vlc-3.0.23/            VLC media player: GPL-2.0+ (COPYING) and LGPL-2.1+
                         (COPYING.LIB, covers libvlc/libvlccore). patches/
                         holds the Nebulae patches when this build's
                         libvlc.dll and Blu-ray plugin are the patched ones.
- libbluray-1.5.0/       Blu-ray access library of the patched Blu-ray plugin,
                         LGPL-2.1+. The stock VLC Blu-ray plugin embeds
                         libbluray 1.4.0 under the same licence family.
- transmission-4.1.3/    transmission-daemon: GPL-2.0 or GPL-3.0 with an
                         OpenSSL linking exception.
- curl-8.16.0/           libcurl.dll shipped by the Transmission MSI.
- openssl-3.5.4/         libcrypto-3-x64.dll / libssl-3-x64.dll (Apache-2.0).
- zlib-1.3.1/            zlib.dll shipped by the Transmission MSI.
- tailscale-1.104.1/     tailscale.exe / tailscaled.exe (BSD-3-Clause).
- microsoft-vc-redist-license.rtf
                         Microsoft Visual C++ 2015-2022 runtime DLLs placed
                         next to the Transmission daemon, extracted verbatim
                         from Microsoft's own installer.
- Eclipse Temurin JRE (version recorded in resources/jre/release) keeps its own notices in resources/jre/NOTICE
  and resources/jre/legal/ (GPL-2.0 with the Classpath Exception).

Source code for the LGPL/GPL components is available from the upstream
projects; exact source URLs and SHA-256 digests are recorded in
build-manifest.json and scripts/windows/inputs.lock.json of the source tree.
"""


def stage_licenses(cache: Path, inputs: dict, rec: Recorder, patched: bool) -> None:
    lic = rec.root / "resources" / "licenses"
    tar_src = fetch_inputs.ensure("vlc-src", inputs["vlc-src"], cache)
    extract_tar_members(tar_src, {
        "vlc-3.0.23/COPYING": "resources/licenses/vlc-3.0.23/COPYING",
        "vlc-3.0.23/COPYING.LIB": "resources/licenses/vlc-3.0.23/COPYING.LIB",
    }, rec, "vlc-3.0.23.tar.xz (official, SHA-256 pinned)")
    lb_src = fetch_inputs.ensure("libbluray-src", inputs["libbluray-src"], cache)
    extract_tar_members(lb_src, {
        "libbluray-1.5.0/COPYING": "resources/licenses/libbluray-1.5.0/COPYING",
    }, rec, "libbluray-1.5.0.tar.xz (official, SHA-256 pinned)")

    small = (
        ("license-transmission", "transmission-4.1.3/COPYING"),
        ("license-curl", "curl-8.16.0/COPYING"),
        ("license-openssl", "openssl-3.5.4/LICENSE.txt"),
        ("license-zlib", "zlib-1.3.1/LICENSE"),
        ("license-tailscale", "tailscale-1.104.1/LICENSE"),
    )
    for name, dest_rel in small:
        entry = inputs[name]
        rec.copy(fetch_inputs.ensure(name, entry, cache), lic / dest_rel,
                 f"{entry['file']} (upstream licence text, SHA-256 pinned)")
    rec.write("resources/licenses/README.txt", LICENSE_README.encode(), "Nebulae (this build)")
    if not patched:
        rec.write("resources/licenses/vlc-3.0.23/STOCK-RUNTIME.txt",
                  b"This build ships the unmodified official VLC 3.0.23 win64 runtime.\n"
                  b"The Nebulae Blu-ray menu patches are NOT part of it; the Blu-ray plugin\n"
                  b"embeds libbluray 1.4.0 (LGPL-2.1+), whose licence text is alongside.\n",
                  "Nebulae (this build)")


# --- audit + manifest ------------------------------------------------------------

def audit_tree(rec: Recorder, patched: bool) -> dict:
    report = pe_audit.audit(rec.root, [], "x64", pe_audit.NEBULAE_LAYOUT, {})
    problems = []
    if report["missing"]:
        problems.append(f"unresolved imports: {sorted(report['missing'])}")
    if report["misplaced"]:
        problems.append(f"misplaced DLLs: {sorted(report['misplaced'])}")
    if report["vcredist"]:
        problems.append(f"Visual C++ runtime still unresolved: {sorted(report['vcredist'])}")
    if report["wrong_arch"]:
        problems.append("not x64: " + ", ".join(w["path"] for w in report["wrong_arch"]))
    if report["unreadable"]:
        problems.append("unreadable PE: " + ", ".join(u["path"] for u in report["unreadable"]))
    if (rec.root / "resources" / "resources").exists():
        problems.append("incorrect double 'resources/resources' nesting detected")
    for f in rec.files:
        if "resources/resources" in f["path"]:
            problems.append(f"file staged under double resources nesting: {f['path']}")

    libvlc = rec.root / "resources" / "vlc" / "libvlc.dll"
    exports = pe_audit.parse_pe(libvlc.read_bytes()).exports if libvlc.is_file() else []
    if "libvlc_media_player_navigate" not in exports:
        problems.append("libvlc.dll does not export libvlc_media_player_navigate; wrong file?")
    missing_custom = [s for s in CUSTOM_EXPORTS if s not in exports]
    if patched and missing_custom:
        problems.append(f"patched libvlc.dll lacks the Nebulae entry points: {missing_custom}")
    if not patched and not missing_custom:
        problems.append("stock libvlc.dll unexpectedly exports the Nebulae entry points")
    if problems:
        fail("audit failed; manifest not written:\n" + "\n".join(f"  - {p}" for p in problems))
    print(pe_audit._summary(report))
    return report


def write_manifest(rec: Recorder, inputs: dict, patched: bool, report: dict | None,
                   warnings: list[str], path: Path) -> None:
    try:
        rev = subprocess.run(["git", "-C", str(Path(__file__).resolve().parents[2]),
                              "rev-parse", "HEAD"], capture_output=True, text=True, timeout=15)
        git_rev = rev.stdout.strip() if rev.returncode == 0 else "unknown"
    except (OSError, subprocess.SubprocessError):
        git_rev = "unknown"
    manifest = {
        "schema": 1,
        "platform": "windows-x86_64",
        "staged_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "git_rev": git_rev,
        "vlc_version": "3.0.23",
        "patched_vlc": patched,
        "menu_repairs": "active" if patched else "inactive (stock libvlc)",
        "inputs": {n: {k: e[k] for k in ("file", "url", "sha256", "bytes", "version", "license")}
                   for n, e in sorted(inputs.items())},
        "files": sorted(rec.files, key=lambda f: f["path"]),
        "pe_audit": None if report is None else {
            "pe_files": report["pe_files"],
            "missing": sorted(report["missing"]),
            "misplaced": sorted(report["misplaced"]),
            "vcredist": sorted(report["vcredist"]),
            "wrong_arch": report["wrong_arch"],
        },
        "warnings": warnings,
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(manifest, indent=1, sort_keys=False) + "\n", encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--cache", type=Path, required=True, help="pinned-input cache (see fetch_inputs.py)")
    ap.add_argument("--out", type=Path, required=True, help="staging root; must not exist or be empty")
    ap.add_argument("--lock", type=Path, default=fetch_inputs.DEFAULT_LOCK)
    ap.add_argument("--modified-vlc", "--patched-vlc", dest="patched_vlc", type=Path,
                    help="directory containing the complete modified VLC runtime tree "
                         "(libvlc.dll, libvlccore.dll, plugins/, and patched-vlc-manifest.json)")
    ap.add_argument("--require-patched", "--require-modified", dest="require_patched", action="store_true",
                    help="fail instead of warning on a stock runtime or incomplete overlay")
    ap.add_argument("--patches-dir", type=Path,
                    default=Path(__file__).resolve().parents[2] / "patches" / "vlc-3.0.23",
                    help="copied into the licence tree when a modified runtime is staged")
    ap.add_argument("--exe", type=Path, action="append", default=[],
                    help="app executable to include in the tree and the audit (e.g. nebulae.exe)")
    ap.add_argument("--manifest", type=Path, help="defaults to <out>/resources/build-manifest.json")
    ap.add_argument("--cab-tool", help="7-Zip executable; auto-detected otherwise")
    ap.add_argument("--offline", action="store_true", help="use only what is already in the cache")
    ap.add_argument("--no-audit", action="store_true", help="skip the PE audit (experiments only)")
    ap.add_argument("--geo-dir", type=Path, help="directory holding the downloaded MaxMind "
        "GeoLite2-Country.mmdb and GeoLite2-ASN.mmdb (see scripts/download_geo_db.sh); "
        "they are copied into resources/geo/ in the staged tree")
    ap.add_argument("--require-geo", action="store_true", help="fail the staging run when the "
        "GeoLite2 databases are not provided; release builds must set this")
    ap.add_argument("--frozen-daemon", type=Path,
        help="frozen patched daemon (transmission-daemon-patched-0.2.8.exe); replaces the stock MSI daemon "
        "after a SHA-256 pin and patch-marker check")
    ap.add_argument("--jre-input", default=os.environ.get("NEBULAE_JRE_INPUT", DEFAULT_JRE_INPUT),
        help="which frozen temurin-jre* input from the lock file to stage (A12); "
        "default temurin-jre-21013 (21.0.13+9, the 0.2.7 JRE); the fallback temurin-jre "
        "(21.0.12+8, the 0.2.8 baseline) also needs verify_installer.py --allow-jre-fallback")
    ap.add_argument("--experimental-bdj-jars-in-plugins-access", action="store_true",
        help="EXPERIMENT-NOT-FOR-RELEASE (ASI-48/49): also copy libbluray-j2se-1.5.0.jar and "
        "libbluray-awt-j2se-1.5.0.jar into resources/vlc/plugins/access/ when the input tree "
        "stores them at the VLC root")
    args = ap.parse_args(argv)

    warnings: list[str] = []
    inputs = fetch_inputs.load_lock(args.lock)
    cab_tool = msi_reader.find_cab_tool(args.cab_tool)
    out: Path = args.out
    if out.exists() and any(out.iterdir()):
        fail(f"--out {out} is not empty; refusing to overlay into it")
    out.mkdir(parents=True, exist_ok=True)
    rec = Recorder(out)

    if args.patched_vlc is None and args.require_patched:
        fail("--require-patched: complete modified VLC runtime tree must be provided via --modified-vlc; stock VLC runtime substitution is strictly prohibited.")
    for exe in args.exe:
        if not exe.is_file():
            fail(f"--exe {exe} not found")
        rec.copy(exe, out / exe.name, "Nebulae build output (this repository)")

    patched = stage_vlc(
        args.cache,
        inputs,
        rec,
        args.patched_vlc,
        args.patches_dir,
        require_modified=args.require_patched,
        experimental_bdj_jars_in_plugins_access=args.experimental_bdj_jars_in_plugins_access,
    )
    if args.experimental_bdj_jars_in_plugins_access:
        warnings.append(
            "EXPERIMENT-NOT-FOR-RELEASE: --experimental-bdj-jars-in-plugins-access enabled; "
            "1.5.0 BD-J jars also staged under resources/vlc/plugins/access/"
        )
    if not patched:
        warnings.append("stock VLC staged: the Blu-ray menu repairs (M-01..M-03) are INACTIVE in this tree (NOT RELEASE-READY)")
    stage_jre(args.cache, inputs, rec, args.jre_input)
    stage_transmission(args.cache, inputs, rec, cab_tool)
    if args.frozen_daemon is not None:
        stage_frozen_daemon(args.frozen_daemon, rec)
    else:
        warnings.append("no --frozen-daemon: the STOCK MSI transmission daemon is staged (NOT RELEASE-READY; verify_installer.py fails it)")
    stage_tailscale(args.cache, inputs, rec, cab_tool)
    stage_vcredist(args.cache, inputs, rec, cab_tool)
    stage_licenses(args.cache, inputs, rec, patched)
    geo_out = out / "resources" / "geo"
    geo_out.mkdir(exist_ok=True)
    if args.geo_dir is not None:
        for name, expected_type in (("GeoLite2-Country.mmdb", "GeoLite2-Country"),
                                   ("GeoLite2-ASN.mmdb", "GeoLite2-ASN")):
            src = args.geo_dir / name
            if src.is_file():
                actual_sha = validate_mmdb_format(src, expected_type)
                pinned_sha = inputs.get(f"geo-{expected_type.lower()}", {}).get("sha256") or PINNED_GEO_HASHES.get(name)
                if args.require_geo:
                    if pinned_sha and actual_sha.lower() != pinned_sha.lower():
                        fail(f"GeoLite2 database {name} SHA-256 mismatch: got {actual_sha}, expected pinned {pinned_sha}. "
                             f"Legitimate database updates must update the pinned digest in inputs.lock.json or PINNED_GEO_HASHES in a reviewed commit.")
                rec.copy(src, geo_out / name, f"MaxMind {name} (format verified, SHA-256 {actual_sha[:12]}...)")
            elif args.require_geo:
                fail(f"--require-geo: {name} not found in --geo-dir {args.geo_dir}")
    elif args.require_geo:
        fail("--require-geo: GeoLite2 databases not provided (--geo-dir); a release build cannot omit them")
    if not (geo_out / "GeoLite2-Country.mmdb").is_file():
        warnings.append("resources/geo holds no GeoLite2-Country.mmdb — pass --geo-dir or place databases in the build cache")
    if not (geo_out / "GeoLite2-ASN.mmdb").is_file():
        warnings.append("resources/geo holds no GeoLite2-ASN.mmdb — pass --geo-dir or place databases in the build cache")
    if not args.exe:
        warnings.append("no --exe given: the audit covers resources only, not nebulae.exe")

    # Anti-regression check: fail immediately if incorrect double nesting was created
    if (out / "resources" / "resources").exists():
        fail("corrupt layout: incorrect double 'resources/resources' nesting detected")
    for f in rec.files:
        if "resources/resources" in f["path"]:
            fail(f"corrupt layout: file staged under double resources nesting: {f['path']}")

    report = None if args.no_audit else audit_tree(rec, patched)
    manifest_path = args.manifest or (out / "resources" / "build-manifest.json")
    write_manifest(rec, inputs, patched, report, warnings, manifest_path)
    total = sum(f["bytes"] for f in rec.files)
    print(f"staged {len(rec.files)} files, {total / 1e6:.1f} MB, patched_vlc={patched}")
    print(f"manifest: {manifest_path}")
    for w in warnings:
        print(f"warning: {w}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (StageError, fetch_inputs.FetchError, msi_reader.MsiError, pe_audit.PeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)
