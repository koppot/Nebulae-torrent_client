#!/usr/bin/env python3
"""Release provenance gate. Refuses (exit 1) unless every rule (a)-(d) holds.

(a) every Nebulae binary inside every asset embeds exactly "<SHA>-clean",
    read from the artifact bytes. zip / tar / tar.gz are opened directly; NSIS
    and MSI installers, deb, rpm and cpio are opened with 7z; a dmg is mounted
    read-only with hdiutil on macOS (7z elsewhere); an AppImage is unpacked
    with unsquashfs at its ELF-derived offset; nested zip / tar / deb / rpm /
    AppImage members are opened too. A bare binary is scanned. Anything that
    cannot be opened FAILS rather than passing, and so does an asset in which no
    Nebulae binary is found. Metadata files (.sig .sha256 .txt .json ...) hold
    no binary and are skipped by name.
(b)-(d) are read from a build record (JSON): fresh_clone, git_status_before /
    git_status_after (both empty), gates (all "passed", no waiver, baseline and
    package manifest included) and unverified_items (each confirmed by the user
    in writing).

A record carrying the NOT-A-RELEASE-ASSET marker (key "marker") describes a
candidate build. Release mode REFUSES such a record, always. Only the explicit
--candidate mode accepts one, and it accepts nothing else; it checks the
embedded build IDs and the record's SHA, prints that it is a candidate check,
and never certifies an asset for publication.

A record that covers an x86_64 (Intel) build must say so: "arch": "x86_64" and
"runtime_tested": "headless-smoke-only" (top level, or one entry of a "builds" list
that has an "arch" and a "runtime_tested" per build). The owner does not test on
Intel hardware, so an x86_64 build may only claim a headless smoke check; any other
value, or a missing field, is refused, and so is an Intel asset (macOS x64) with no
x86_64 entry in the record. This applies to candidate records too.

The record is bound to the approved SHA, not to asset bytes (CI builds its own
assets; their bytes are judged by rule (a)). --require-head also demands that
the checked-out HEAD is the approved SHA. Any unexpected error is a FAIL.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

# The product binary only. A wider pattern (nebulae-*) also matched the installer
# "Nebulae-Setup-x64.exe" and judged its compressed bytes as if it were the binary.
BIN_RE = re.compile(r"^nebulae(\.exe)?$", re.I)
# A bare binary published as an asset under a platform-qualified name (nebulae-linux-x86_64).
ASSET_BIN_RE = re.compile(r"^nebulae(-(linux|macos|darwin|windows)[a-z0-9_-]*)?(\.exe)?$", re.I)
ID_RE = re.compile(rb"[0-9a-f]{40}-(?:clean|dirty|unknown)")
DIRTY_RE = re.compile(rb"[0-9a-f]{40}-dirty")
REQUIRED_GATES = ("baseline_comparison", "package_manifest")
CANDIDATE_MARKER = "NOT-A-RELEASE-ASSET"
INTEL_ARCH = "x86_64"
INTEL_RUNTIME_TESTED = "headless-smoke-only"
INTEL_ASSET_RE = re.compile(r"macos[-_]x64|macos[-_]intel|x86_64[-_]apple[-_]darwin", re.I)
SKIP_EXT = (".sig", ".minisig", ".asc", ".sha256", ".sha512", ".txt", ".json", ".md")
TAR_EXT = (".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar")
SEVENZ_EXT = (".exe", ".msi", ".deb", ".rpm", ".dmg", ".cpio", ".hfs")  # 7z opens a dmg to its inner .hfs
# Wrappers opened when found INSIDE an asset. Installers (.exe/.msi/.dmg) are not
# opened there: a payload carries vendor installers that hold no Nebulae binary.
NESTED_EXT = (".zip", ".cpio", ".hfs", ".appimage", ".deb", ".rpm") + TAR_EXT
MAX_DEPTH = 3


def check_bytes(name, data, sha, errs):
    want = (sha + "-clean").encode()
    if want not in data:
        errs.append(f"{name}: build ID {sha}-clean not found")
    if DIRTY_RE.search(data):
        errs.append(f"{name}: contains a -dirty build ID")
    other = {m for m in ID_RE.findall(data) if m != want and not m.endswith(b"-dirty")}
    if other:
        errs.append(f"{name}: contains a different build ID {sorted(other)[0].decode()}")


def find_7z():
    for cand in ("7z", "7zz", "7za", r"C:\Program Files\7-Zip\7z.exe"):
        found = shutil.which(cand)
        if found:
            return found
    return None


def _inside(root: Path, name: str):
    dest = (root / name).resolve()
    base = root.resolve()
    return dest if dest == base or base in dest.parents else None


def _unzip(path, out, label, errs):
    with zipfile.ZipFile(path) as z:
        for i in z.infolist():
            if i.is_dir():
                continue
            dest = _inside(out, i.filename)
            if dest is None:
                errs.append(f"{label}: member {i.filename!r} escapes the extraction directory")
                return False
            dest.parent.mkdir(parents=True, exist_ok=True)
            with z.open(i) as src, open(dest, "wb") as dst:
                shutil.copyfileobj(src, dst)
    return True


def _untar(path, out, label, errs):
    with tarfile.open(path) as t:
        for m in t.getmembers():
            if not m.isfile():
                continue
            dest = _inside(out, m.name)
            if dest is None:
                errs.append(f"{label}: member {m.name!r} escapes the extraction directory")
                return False
            dest.parent.mkdir(parents=True, exist_ok=True)
            with t.extractfile(m) as src, open(dest, "wb") as dst:
                shutil.copyfileobj(src, dst)
    return True


def _un7z(path, out, label, errs):
    exe = find_7z()
    if not exe:
        errs.append(f"{label}: cannot be opened (7z not found; install 7-Zip to read {Path(path).suffix} containers)")
        return False
    r = subprocess.run([exe, "x", "-y", f"-o{out}", str(path)], capture_output=True, text=True)
    if r.returncode not in (0, 1):  # 1 = warnings only; the binaries are still judged by their bytes
        errs.append(f"{label}: cannot be opened (7z exit {r.returncode}: {(r.stderr or r.stdout)[-200:].strip()})")
        return False
    return True


def appimage_offset(path):
    """Start of the squashfs: end of the ELF section header table (type-2 AppImage)."""
    with open(path, "rb") as f:
        h = f.read(64)
    if len(h) < 64 or h[:4] != b"\x7fELF" or h[4] != 2 or h[5] != 1:
        raise ValueError("not a little-endian ELF64 file")
    (shoff,) = struct.unpack_from("<Q", h, 0x28)
    shentsize, shnum = struct.unpack_from("<HH", h, 0x3A)
    return shoff + shentsize * shnum


def _unappimage(path, out, label, errs):
    exe = shutil.which("unsquashfs")
    if not exe:
        errs.append(f"{label}: cannot be opened (unsquashfs not found)")
        return False
    try:
        offset = appimage_offset(path)
    except (OSError, ValueError, struct.error) as e:
        errs.append(f"{label}: cannot be opened ({e})")
        return False
    r = subprocess.run([exe, "-f", "-o", str(offset), "-d", str(Path(out) / "root"), str(path)],
                       capture_output=True, text=True)
    if r.returncode != 0:
        errs.append(f"{label}: cannot be opened (unsquashfs exit {r.returncode}: {(r.stderr or r.stdout)[-200:].strip()})")
        return False
    return True


def scan_tree(root, label, sha, errs, depth=0):
    """Check every Nebulae binary under root; returns how many were found."""
    seen = 0
    for dirpath, _dirs, files in os.walk(root):
        for fn in sorted(files):
            f = Path(dirpath) / fn
            if f.is_symlink():
                continue
            rel = f.relative_to(root).as_posix()
            if BIN_RE.match(fn):
                seen += 1
                check_bytes(f"{label}:{rel}", f.read_bytes(), sha, errs)
            elif depth < MAX_DEPTH and fn.lower().endswith(NESTED_EXT):
                seen += scan_container(f, f"{label}:{rel}", sha, errs, depth + 1, required=False)
    return seen


def _scan_dmg(path, label, sha, errs, depth):
    mnt = tempfile.mkdtemp(prefix="nebulae-prov-dmg-")
    attached = False
    try:
        r = subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-noverify", "-mountpoint", mnt, str(path)],
                           capture_output=True, text=True)
        if r.returncode != 0:
            errs.append(f"{label}: cannot be opened (hdiutil attach exit {r.returncode}: {r.stderr[-200:].strip()})")
            return 0
        attached = True
        return scan_tree(mnt, label, sha, errs, depth)
    finally:
        if attached:
            d = subprocess.run(["hdiutil", "detach", mnt], capture_output=True)
            if d.returncode != 0:
                subprocess.run(["hdiutil", "detach", "-force", mnt], capture_output=True)
        try:
            os.rmdir(mnt)
        except OSError:
            pass


def scan_container(path, label, sha, errs, depth=0, required=True):
    p = Path(path)
    n = p.name.lower()
    if depth > MAX_DEPTH:
        errs.append(f"{label}: containers nested deeper than {MAX_DEPTH}")
        return 0
    if n.endswith(".dmg") and sys.platform == "darwin" and shutil.which("hdiutil"):
        seen = _scan_dmg(p, label, sha, errs, depth)
    else:
        if n.endswith(".zip"):
            opener = _unzip
        elif n.endswith(TAR_EXT):
            opener = _untar
        elif n.endswith(".appimage"):
            opener = _unappimage
        elif n.endswith(SEVENZ_EXT):
            opener = _un7z
        else:
            errs.append(f"{label}: cannot be opened here (unknown container type)")
            return 0
        with tempfile.TemporaryDirectory(prefix="nebulae-prov-") as tmp:
            try:
                ok = opener(p, Path(tmp), label, errs)
            except (OSError, zipfile.BadZipFile, tarfile.TarError, EOFError) as e:
                errs.append(f"{label}: cannot be opened ({type(e).__name__}: {e})")
                ok = False
            if not ok:
                return 0
            seen = scan_tree(tmp, label, sha, errs, depth)
    if seen == 0 and required:
        errs.append(f"{label}: no Nebulae binary found inside")
    return seen


def check_asset(path, sha, errs):
    """Check one asset; returns how many Nebulae binaries were read from it."""
    p = Path(path)
    if not p.is_file():
        errs.append(f"{p.name}: not a file")
        return 0
    n = p.name.lower()
    if n.endswith(SKIP_EXT):
        return 0
    if ASSET_BIN_RE.match(p.name):
        check_bytes(p.name, p.read_bytes(), sha, errs)
        return 1
    return scan_container(p, p.name, sha, errs)


def is_candidate_record(rec):
    return isinstance(rec, dict) and (rec.get("marker") == CANDIDATE_MARKER or rec.get("candidate") is True)


def record_builds(rec):
    """The per-build entries of a record: the "builds" list, else the top-level arch fields."""
    builds = rec.get("builds")
    if builds is not None:
        return builds if isinstance(builds, list) else None
    if "arch" in rec or "runtime_tested" in rec:
        return [{"arch": rec.get("arch"), "runtime_tested": rec.get("runtime_tested")}]
    return []


def check_arch_fields(rec, assets, errs):
    """An x86_64 build must be recorded as headless-smoke-only; an Intel asset needs an x86_64 entry."""
    builds = record_builds(rec)
    if builds is None or not all(isinstance(b, dict) for b in builds):
        errs.append('record: "builds" must be a list of objects with "arch" and "runtime_tested"')
        return
    intel = [b for b in builds if b.get("arch") == INTEL_ARCH]
    for b in builds:
        if b.get("arch") not in ("arm64", INTEL_ARCH):
            errs.append(f'record: build arch {b.get("arch")!r} is missing or not arm64/x86_64')
    for b in intel:
        if b.get("runtime_tested") != INTEL_RUNTIME_TESTED:
            errs.append(f'record: x86_64 build must have runtime_tested "{INTEL_RUNTIME_TESTED}", not {b.get("runtime_tested")!r}')
    names = [Path(a).name for a in assets]
    if any(INTEL_ASSET_RE.search(n) for n in names) and not intel:
        errs.append("record: an x86_64 (Intel) asset is given but the record has no x86_64 build entry with runtime_tested")


def check_candidate_record(rec, sha, errs, assets=()):
    """Candidate mode: the record must carry the marker and name the checked SHA.
    The release rules (b)-(d) do not apply and are NOT checked."""
    if not is_candidate_record(rec) or rec.get("marker") != CANDIDATE_MARKER:
        errs.append(f"record: candidate mode requires the {CANDIDATE_MARKER} marker in the build record")
    if rec.get("sha") != sha:
        errs.append("record: sha does not match the checked SHA")
    check_arch_fields(rec, assets, errs)


def check_record(rec, sha, errs, assets=()):
    if is_candidate_record(rec):
        errs.append(f"record: build record is marked {CANDIDATE_MARKER} (candidate); release mode refuses it")
    if rec.get("sha") != sha:
        errs.append("record: sha does not match the approved SHA")
    if rec.get("fresh_clone") is not True:
        errs.append("record: not built from a fresh clone")
    for k in ("git_status_before", "git_status_after"):
        if rec.get(k) != "":
            errs.append(f"record: {k} is missing or not clean")
    gates = rec.get("gates") or {}
    for g in REQUIRED_GATES:
        if g not in gates:
            errs.append(f"record: gate {g} missing")
    for g, v in gates.items():
        if v != "passed":
            errs.append(f"record: gate {g} is {v!r}, not passed (waivers are not accepted)")
    if rec.get("waivers"):
        errs.append("record: waivers present")
    for item in rec.get("unverified_items") or []:
        if not (isinstance(item, dict) and item.get("user_confirmed_in_writing") is True):
            errs.append(f"record: UNVERIFIED item not confirmed by the user: {item}")
    if rec.get("tracked_file_workaround"):
        errs.append("record: a tracked file was modified as a build workaround")
    check_arch_fields(rec, assets, errs)


def check_head(sha, errs):
    try:
        r = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True)
    except OSError as e:
        errs.append(f"head: git not runnable ({e})")
        return
    head = r.stdout.strip()
    if r.returncode != 0 or head != sha:
        errs.append(f"head: checked-out HEAD {head or '?'} is not the approved SHA {sha}")


def verify(sha, assets, record, record_only=False, require_head=False, candidate=False):
    errs = []
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        return ["sha must be a full 40-character lowercase SHA"]
    if require_head:
        check_head(sha, errs)
    if not assets and not record_only:
        errs.append("no assets given")
    if assets and record_only:
        errs.append("--record-only cannot be combined with assets")
    checked = sum(check_asset(a, sha, errs) for a in assets)
    if assets and checked == 0:
        errs.append("no Nebulae binary was read from any asset (only metadata files given?)")
    if record is None:
        errs.append("no build record given")
    elif candidate:
        check_candidate_record(record, sha, errs, assets)
    else:
        check_record(record, sha, errs, assets)
    return errs


def load_record(path, env_name):
    if path and env_name:
        raise ValueError("give --record or --record-env, not both")
    if env_name:
        raw = os.environ.get(env_name, "")
        if not raw.strip():
            raise ValueError(f"environment variable {env_name} is empty or unset")
        return json.loads(raw)
    if path:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    return None


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--sha", required=True)
    ap.add_argument("--record")
    ap.add_argument("--record-env", help="name of an environment variable holding the record JSON")
    ap.add_argument("--record-only", action="store_true", help="check the record (and HEAD) with no assets")
    ap.add_argument("--require-head", action="store_true", help="HEAD of the current checkout must equal --sha")
    ap.add_argument("--candidate", action="store_true",
                    help=f"candidate check: needs a record marked {CANDIDATE_MARKER}; never valid for a publishable asset")
    ap.add_argument("assets", nargs="*")
    a = ap.parse_args(argv)
    try:
        rec = load_record(a.record, a.record_env)
        errs = verify(a.sha, a.assets, rec, a.record_only, a.require_head, a.candidate)
    except Exception as e:  # noqa: BLE001 - a gate that crashes must refuse, not pass
        errs = [f"internal error: {type(e).__name__}: {e}"]
    for e in errs:
        print("FAIL", e)
    if a.candidate:
        print("PROVENANCE CANDIDATE CHECK", "FAILED" if errs else f"OK ({CANDIDATE_MARKER}: not a release gate)")
    else:
        print("PROVENANCE", "FAILED" if errs else "OK")
    return 1 if errs else 0


if __name__ == "__main__":
    sys.exit(main())
