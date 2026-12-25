#!/usr/bin/env python3
"""Verify the pinned WebView2 offline installer cache and seed Tauri's cache dir.

Microsoft rotates the fwlink GUID behind ``offlineInstaller`` without notice.
To prevent silent drift during ``tauri build --bundles nsis``:
1. Assert ``inputs.lock.json`` (``webview2-offline-x64``) and
   ``expected-values.json`` (``$TEMP/MicrosoftEdgeWebView2RuntimeInstaller.exe``)
   agree on exact byte size and SHA-256.
2. Verify the local cache copy (``--cache`` / ``MicrosoftEdgeWebView2RuntimeInstallerX64.exe``)
   matches that size and SHA-256 without downloading anything.
3. Optionally copy the verified installer into
   ``<tauri_cache>/x64/<guid>/MicrosoftEdgeWebView2RuntimeInstallerX64.exe``
   so Tauri reuses the pinned file instead of silently fetching a newer build.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
from pathlib import Path

DEFAULT_LOCK = Path(__file__).with_name("inputs.lock.json")
DEFAULT_EXPECTED = Path(__file__).with_name("expected-values.json")
LOCK_KEY = "webview2-offline-x64"
EXPECTED_KEY = "$TEMP/MicrosoftEdgeWebView2RuntimeInstaller.exe"
_GUID_RE = re.compile(r"/files/([0-9a-fA-F-]{36})/")
_CHUNK = 1 << 20


class PinError(RuntimeError):
    pass


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(_CHUNK), b""):
            h.update(chunk)
    return h.hexdigest()


def load_agreed_pin(lock_path: Path = DEFAULT_LOCK, expected_path: Path = DEFAULT_EXPECTED) -> dict:
    lock = json.loads(Path(lock_path).read_text(encoding="utf-8"))
    exp = json.loads(Path(expected_path).read_text(encoding="utf-8"))
    entry = lock["inputs"][LOCK_KEY]
    pinned = exp["pinned"][EXPECTED_KEY]
    if entry["bytes"] != pinned["size"] or entry["sha256"] != pinned["sha256"]:
        raise PinError(
            f"WebView2 pin mismatch between {lock_path.name} "
            f"({entry['bytes']} B, {entry['sha256']}) and {expected_path.name} "
            f"({pinned['size']} B, {pinned['sha256']})"
        )
    m = _GUID_RE.search(entry["url"])
    if not m:
        raise PinError(f"cannot extract Microsoft file GUID from URL: {entry['url']}")
    return {
        "file": entry["file"],
        "url": entry["url"],
        "guid": m.group(1).lower(),
        "bytes": entry["bytes"],
        "sha256": entry["sha256"],
    }


def verify_file(path: Path, pin: dict) -> None:
    if not path.is_file():
        raise PinError(f"pinned WebView2 installer missing from cache: {path}")
    got_size = path.stat().st_size
    if got_size != pin["bytes"]:
        raise PinError(f"{path}: size {got_size} B != pinned {pin['bytes']} B")
    got_sha = sha256_file(path)
    if got_sha != pin["sha256"]:
        raise PinError(f"{path}: sha256 {got_sha} != pinned {pin['sha256']}")


def seed_tauri_cache(
    cache_dir: Path,
    tauri_cache_root: Path | None = None,
    lock_path: Path = DEFAULT_LOCK,
    expected_path: Path = DEFAULT_EXPECTED,
) -> Path:
    pin = load_agreed_pin(lock_path, expected_path)
    src = Path(cache_dir) / pin["file"]
    verify_file(src, pin)

    if tauri_cache_root is None:
        local_app_data = os.environ.get("LOCALAPPDATA")
        if not local_app_data:
            return src
        tauri_cache_root = Path(local_app_data) / "tauri"

    dst_dir = Path(tauri_cache_root) / "x64" / pin["guid"]
    dst = dst_dir / pin["file"]
    if dst.is_file():
        try:
            verify_file(dst, pin)
            return dst
        except PinError:
            pass
    dst_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)
    verify_file(dst, pin)
    return dst


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--cache", type=Path, required=True, help="local pinned-input cache (e.g. C:\\nebulae-cache)")
    ap.add_argument("--tauri-cache", type=Path, help="override Tauri cache root (defaults to %%LOCALAPPDATA%%\\tauri)")
    ap.add_argument("--lock", type=Path, default=DEFAULT_LOCK)
    ap.add_argument("--expected", type=Path, default=DEFAULT_EXPECTED)
    args = ap.parse_args(argv)
    try:
        dst = seed_tauri_cache(args.cache, args.tauri_cache, args.lock, args.expected)
    except PinError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    pin = load_agreed_pin(args.lock, args.expected)
    print(f"OK webview2-offline-x64 {pin['bytes']} B {pin['sha256']} -> {dst}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
