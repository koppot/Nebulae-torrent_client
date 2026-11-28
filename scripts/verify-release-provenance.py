#!/usr/bin/env python3
"""Release provenance gate. Refuses (exit 1) unless every rule (a)-(d) holds.

(a) every Nebulae binary inside every asset embeds exactly "<SHA>-clean",
    read from the artifact bytes (zip / tar / tar.gz are opened; a bare binary
    is scanned; anything else cannot be read and FAILS rather than passing).
(b)-(d) are read from a build record (JSON): fresh_clone, git_status_before /
    git_status_after (both empty), gates (all "passed", no waiver, baseline and
    package manifest included) and unverified_items (each confirmed by the user
    in writing).
"""
import argparse, io, json, re, sys, tarfile, zipfile
from pathlib import Path

BIN_RE = re.compile(r"^nebulae(-[a-z0-9_-]+)?(\.exe)?$", re.I)
DIRTY_RE = re.compile(rb"[0-9a-f]{40}-dirty")
REQUIRED_GATES = ("baseline_comparison", "package_manifest")


def check_bytes(name, data, sha, errs):
    want = (sha + "-clean").encode()
    if want not in data:
        errs.append(f"{name}: build ID {sha}-clean not found")
    if DIRTY_RE.search(data):
        errs.append(f"{name}: contains a -dirty build ID")
    other = {m for m in re.findall(rb"[0-9a-f]{40}-clean", data) if m != want}
    if other:
        errs.append(f"{name}: contains a different build ID {sorted(other)[0].decode()}")


def check_asset(path, sha, errs):
    p = Path(path)
    n = p.name.lower()
    seen = 0
    if n.endswith(".zip"):
        with zipfile.ZipFile(p) as z:
            for i in z.infolist():
                if BIN_RE.match(Path(i.filename).name):
                    seen += 1
                    check_bytes(f"{p.name}:{i.filename}", z.read(i), sha, errs)
    elif n.endswith((".tar.gz", ".tgz", ".tar")):
        with tarfile.open(p) as t:
            for m in t.getmembers():
                if m.isfile() and BIN_RE.match(Path(m.name).name):
                    seen += 1
                    check_bytes(f"{p.name}:{m.name}", t.extractfile(m).read(), sha, errs)
    elif BIN_RE.match(p.name):
        seen = 1
        check_bytes(p.name, p.read_bytes(), sha, errs)
    else:
        errs.append(f"{p.name}: container cannot be opened here (MSI/EXE/DMG); verify its extracted payload and pass the binaries")
        return
    if seen == 0:
        errs.append(f"{p.name}: no Nebulae binary found inside")


def check_record(rec, sha, errs):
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


def verify(sha, assets, record):
    errs = []
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        return ["sha must be a full 40-character lowercase SHA"]
    if not assets:
        errs.append("no assets given")
    for a in assets:
        check_asset(a, sha, errs)
    if record is None:
        errs.append("no build record given")
    else:
        check_record(record, sha, errs)
    return errs


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--sha", required=True)
    ap.add_argument("--record")
    ap.add_argument("assets", nargs="*")
    a = ap.parse_args(argv)
    rec = json.loads(Path(a.record).read_text()) if a.record else None
    errs = verify(a.sha, a.assets, rec)
    for e in errs:
        print("FAIL", e)
    print("PROVENANCE", "FAILED" if errs else "OK")
    return 1 if errs else 0


if __name__ == "__main__":
    sys.exit(main())
