#!/usr/bin/env python3
"""
Generate a Tauri 2-compliant latest.json updater manifest for draft test-builds release.

Fails closed: latest.json is only written after verify-release-provenance.py
accepts --sha, --record and every asset listed, and only platforms whose payload
file is among those verified assets may appear in it.

usage: generate-updater-manifest.py --sha <40hex> --record <record.json>
       [--tag <release-tag>] [--needle PLATFORM=TEXT]... asset...

--tag    release tag in the download URLs (default: test-builds).
--needle override the trusted-comment needle for one platform, e.g.
         --needle windows-x86_64=Nebulae-Setup-x64.exe (the CI-installer
         default is setup.exe). Repeatable.
"""
import argparse
import base64
import importlib.util
import os
import glob
import json
import sys
import datetime
from pathlib import Path


def load_gate():
    spec = importlib.util.spec_from_file_location(
        "verify_release_provenance",
        Path(__file__).resolve().with_name("verify-release-provenance.py"),
    )
    gate = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(gate)
    return gate


def verify_sig_comment(sig_str, expected_needle, platform_name):
    """Fail closed unless the signature's trusted comment names expected_needle."""
    if not sig_str:
        return
    decoded_text = sig_str
    if not sig_str.startswith("untrusted comment"):
        try:
            decoded_text = base64.b64decode(sig_str.strip()).decode("utf-8", errors="ignore")
        except Exception as e:
            raise RuntimeError(f"FATAL: Could not base64 decode {platform_name} signature: {e}")

    trusted_line = ""
    for line in decoded_text.splitlines():
        if line.startswith("trusted comment:"):
            trusted_line = line
            break

    if not trusted_line:
        raise RuntimeError(f"FATAL: Missing trusted comment in {platform_name} signature!")

    if expected_needle.lower() not in trusted_line.lower():
        raise RuntimeError(
            f"FATAL: {platform_name} signature trusted comment ({trusted_line}) "
            f"does not match expected file needle '{expected_needle}'! Aborting publication."
        )
    print(f"Verified {platform_name} signature: {trusted_line}")


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--sha", required=True)
    ap.add_argument("--record", required=True)
    ap.add_argument("--tag", default="test-builds",
                    help="release tag for the download URLs (default: test-builds)")
    ap.add_argument("--needle", action="append", default=[], metavar="PLATFORM=TEXT",
                    help="override the trusted-comment needle for one platform")
    ap.add_argument("assets", nargs="+")
    args = ap.parse_args(argv)

    needles = {}
    for spec in args.needle:
        if "=" not in spec:
            print(f"REFUSED: --needle must be PLATFORM=TEXT, got {spec!r}", file=sys.stderr)
            return 1
        platform, text = spec.split("=", 1)
        needles[platform] = text

    record = json.loads(Path(args.record).read_text(encoding="utf-8"))
    errs = load_gate().verify(args.sha, args.assets, record)
    if errs:
        for e in errs:
            print("FAIL", e, file=sys.stderr)
        print("REFUSED: provenance gate failed, latest.json not written", file=sys.stderr)
        return 1
    verified = {Path(a).name for a in args.assets}

    repo = os.environ.get("GH_REPO", "koppot/Nebulae-torrent_client").strip()
    repo_url = f"https://github.com/{repo}"
    base_url = f"{repo_url}/releases/download/{args.tag}"

    # Read version from tauri.conf.json
    conf_path = Path("src-tauri/tauri.conf.json")
    if conf_path.exists():
        with open(conf_path, "r", encoding="utf-8") as f:
            version = json.load(f).get("version", "0.2.2")
    else:
        version = os.environ.get("APP_VERSION", "0.2.2").strip()

    def read_sig(pattern):
        matches = glob.glob(pattern, recursive=True)
        if matches:
            with open(matches[0], "r", encoding="utf-8") as f:
                return f.read().strip()
        return ""

    manifest = {
        "version": version,
        "notes": f"Nebulae test build ({version}) with silent background auto-updates.",
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": {}
    }

    # platform -> (sig glob, default trusted-comment needle, payload file name)
    PLATFORMS = [
        ("darwin-aarch64", "artifacts/**/Nebulae-macOS-arm64*tar.gz.sig",
         "Nebulae.app.tar.gz", "Nebulae-macOS-arm64.dmg-app.tar.gz"),
        ("darwin-x86_64", "artifacts/**/Nebulae-macOS-x64*tar.gz.sig",
         "Nebulae.app.tar.gz", "Nebulae-macOS-x64.dmg-app.tar.gz"),
        ("linux-x86_64", "artifacts/**/Nebulae-Linux*AppImage.tar.gz.sig",
         "AppImage", "Nebulae-Linux-x86_64.AppImage.tar.gz"),
        ("windows-x86_64", "artifacts/**/Nebulae-Setup-x64.exe.sig",
         "setup.exe", "Nebulae-Setup-x64.exe"),
    ]

    for platform, sig_glob, default_needle, payload_name in PLATFORMS:
        sig = read_sig(sig_glob)
        if not sig:
            continue
        verify_sig_comment(sig, needles.get(platform, default_needle), platform)
        manifest["platforms"][platform] = {
            "signature": sig,
            "url": f"{base_url}/{payload_name}"
        }

    if not manifest["platforms"]:
        print("REFUSED: no platform signature found; latest.json not written", file=sys.stderr)
        return 1
    unverified = sorted(
        p for p, v in manifest["platforms"].items() if Path(v["url"]).name not in verified
    )
    if unverified:
        print(f"REFUSED: no verified asset for platform(s) {', '.join(unverified)}; latest.json not written", file=sys.stderr)
        return 1

    out_file = Path("latest.json")
    with open(out_file, "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2)

    print(f"Generated {args.tag} latest.json:")
    print(json.dumps(manifest, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
