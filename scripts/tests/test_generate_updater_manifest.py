#!/usr/bin/env python3
"""Round 5 item 13: generate-updater-manifest.py fails closed. latest.json is
written only after verify-release-provenance.py accepts the SHA, the build
record and every listed asset, and only platforms whose payload file was
verified may appear in it.

Behaviour tests run the script in a throwaway directory with synthetic assets.

Run: python3 -m pytest scripts/tests/test_generate_updater_manifest.py
"""
import base64
import io
import json
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "generate-updater-manifest.py"
SHA = "a" * 40
OTHER_SHA = "b" * 40


def good_record(sha=SHA):
    return {
        "sha": sha,
        "fresh_clone": True,
        "git_status_before": "",
        "git_status_after": "",
        "gates": {"baseline_comparison": "passed", "package_manifest": "passed"},
        "waivers": [],
        "unverified_items": [],
    }


def mac_asset(directory, sha=SHA):
    """A .tar.gz whose payload is a file named nebulae embedding <sha>-clean."""
    path = Path(directory) / "Nebulae-macOS-arm64.dmg-app.tar.gz"
    payload = b"\x7fELF  " + sha.encode() + b"-clean\x00 padding"
    with tarfile.open(path, "w:gz") as tar:
        info = tarfile.TarInfo("Nebulae.app/Contents/MacOS/nebulae")
        info.size = len(payload)
        tar.addfile(info, io.BytesIO(payload))
    return path


def mac_sig(directory):
    sig_dir = Path(directory) / "artifacts" / "mac"
    sig_dir.mkdir(parents=True, exist_ok=True)
    raw = b"signature bytes\ntrusted comment: timestamp Nebulae.app.tar.gz\n"
    (sig_dir / "Nebulae-macOS-arm64.dmg-app.tar.gz.sig").write_text(
        base64.b64encode(raw).decode() + "\n", encoding="utf-8")


class GenerateUpdaterManifest(unittest.TestCase):
    def run_script(self, cwd, *args):
        return subprocess.run(
            ["python3", str(SCRIPT), *args], cwd=cwd,
            capture_output=True, text=True, timeout=60)

    def test_verified_asset_and_record_produce_latest_json(self):
        with tempfile.TemporaryDirectory() as d:
            asset = mac_asset(d)
            mac_sig(d)
            rec = Path(d) / "record.json"
            rec.write_text(json.dumps(good_record()))
            r = self.run_script(d, "--sha", SHA, "--record", str(rec), str(asset))
            self.assertEqual(r.returncode, 0, r.stderr)
            manifest = json.loads((Path(d) / "latest.json").read_text())
            self.assertIn("darwin-aarch64", manifest["platforms"])

    def test_a_binary_with_the_wrong_build_id_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            asset = mac_asset(d, sha=OTHER_SHA)
            mac_sig(d)
            rec = Path(d) / "record.json"
            rec.write_text(json.dumps(good_record()))
            r = self.run_script(d, "--sha", SHA, "--record", str(rec), str(asset))
            self.assertEqual(r.returncode, 1)
            self.assertIn("REFUSED", r.stderr)
            self.assertFalse((Path(d) / "latest.json").exists())

    def test_a_record_with_a_waiver_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            asset = mac_asset(d)
            mac_sig(d)
            record = good_record()
            record["waivers"] = ["baseline diff waived by hand"]
            rec = Path(d) / "record.json"
            rec.write_text(json.dumps(record))
            r = self.run_script(d, "--sha", SHA, "--record", str(rec), str(asset))
            self.assertEqual(r.returncode, 1)
            self.assertFalse((Path(d) / "latest.json").exists())

    def test_no_platform_signature_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            asset = mac_asset(d)
            rec = Path(d) / "record.json"
            rec.write_text(json.dumps(good_record()))
            r = self.run_script(d, "--sha", SHA, "--record", str(rec), str(asset))
            self.assertEqual(r.returncode, 1)
            self.assertIn("no platform signature", r.stderr)
            self.assertFalse((Path(d) / "latest.json").exists())

    def test_a_platform_whose_payload_was_not_verified_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            mac_sig(d)  # signature for the mac payload, but that payload is not listed
            other = Path(d) / "nebulae-linux-x86_64"
            other.write_bytes(SHA.encode() + b"-clean\x00")
            rec = Path(d) / "record.json"
            rec.write_text(json.dumps(good_record()))
            r = self.run_script(d, "--sha", SHA, "--record", str(rec), str(other))
            self.assertEqual(r.returncode, 1)
            self.assertIn("no verified asset", r.stderr)
            self.assertFalse((Path(d) / "latest.json").exists())


if __name__ == "__main__":
    unittest.main()
