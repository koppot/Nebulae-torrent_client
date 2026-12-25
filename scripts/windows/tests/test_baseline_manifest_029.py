"""Tests for the 0.2.9 baseline manifest CSV and verify_installer.py integration."""
import csv
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SCRIPTS_WIN = REPO / "scripts" / "windows"
VERIFY = SCRIPTS_WIN / "verify_installer.py"
MANIFEST_029 = SCRIPTS_WIN / "baseline-manifest-0.2.9.csv"
SHA = "c" * 40


class BaselineManifest029Tests(unittest.TestCase):
    def test_manifest_029_exists_and_has_expected_rows(self):
        self.assertTrue(MANIFEST_029.is_file())
        with open(MANIFEST_029, newline="", encoding="utf-8") as f:
            rows = list(csv.DictReader(f))
        self.assertGreaterEqual(len(rows), 938)
        paths = {r["path"] for r in rows}
        self.assertIn("nebulae.exe", paths)
        self.assertIn("resources/vlc/libbluray-4.dll", paths)
        self.assertIn("resources/vlc/libbluray-j2se-1.5.0.jar", paths)
        self.assertIn("resources/vlc/libbluray-awt-j2se-1.5.0.jar", paths)
        self.assertIn("resources/geo/GeoLite2-ASN.mmdb", paths)
        self.assertIn("resources/geo/GeoLite2-Country.mmdb", paths)

    def test_verify_installer_skips_generated_build_manifest_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            root = t / "payload"
            (root / "resources").mkdir(parents=True)
            (root / "nebulae.exe").write_bytes(f"{SHA}-clean".encode())
            (root / "resources" / "build-manifest.json").write_text('{"ts":"changed"}', encoding="utf-8")
            mf = t / "mini.csv"
            with open(mf, "w", newline="", encoding="utf-8") as f:
                w = csv.writer(f)
                w.writerow(["path", "size_pub_0.2.9", "sha256_pub", "category"])
                w.writerow(["resources/build-manifest.json", "10", "0" * 64, "app resources"])
            report = t / "report.json"
            subprocess.run(
                [sys.executable, str(VERIFY), "--dir", str(root), "--expected-sha", SHA,
                 "--manifest", str(mf), "--report", str(report)],
                capture_output=True,
                text=True,
            )
            rows = {r["check"]: r for r in json.loads(report.read_text(encoding="utf-8"))}
            self.assertEqual(rows["manifest cross-check"]["result"], "PASS")
            self.assertIn("0 hashes compared, 0 missing, 0 differing", rows["manifest cross-check"]["detail"])


if __name__ == "__main__":
    unittest.main()
