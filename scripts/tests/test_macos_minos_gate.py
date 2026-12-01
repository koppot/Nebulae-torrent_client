#!/usr/bin/env python3
"""Tests for the macOS minimum-version gate and brotli removal."""
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
AUDIT = ROOT / "scripts" / "audit-macos-bundle.py"
MACOS_TSV = ROOT / "scripts" / "baseline-allow" / "macos.tsv"
RELEASE_YML = ROOT / ".github" / "workflows" / "release.yml"


@unittest.skipUnless(sys.platform == "darwin" and shutil.which("clang"), "builds Mach-O fixtures on macOS")
class MacosMinosGateTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="nebulae_minos_"))
        src = cls.tmp / "m.c"
        src.write_text("int main(void){return 0;}\n")
        cls.bin11 = cls.tmp / "bin11"
        cls.bin13 = cls.tmp / "bin13"
        subprocess.run(["clang", "-mmacosx-version-min=11.0", "-o", str(cls.bin11), str(src)], check=True)
        subprocess.run(["clang", "-mmacosx-version-min=13.0", "-o", str(cls.bin13), str(src)], check=True)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def _audit(self, tree, *extra):
        return subprocess.run(
            [sys.executable, str(AUDIT), str(tree), "--arch", "", "--max-minos", "11.0", "--strict", *extra],
            capture_output=True, text=True, timeout=60,
        )

    def test_tailscale_exempt_while_non_exempt_minos_above_11_fails(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "MacOS").mkdir()
            (root / "Resources" / "engine" / "tailscale").mkdir(parents=True)
            shutil.copy(self.bin11, root / "MacOS" / "nebulae")
            shutil.copy(self.bin13, root / "Resources" / "engine" / "tailscale" / "tailscale")
            shutil.copy(self.bin13, root / "Resources" / "engine" / "tailscale" / "tailscaled")

            r_ok = self._audit(root, "--allow-minos", "tailscale", "--allow-minos", "tailscaled")
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)

            shutil.copy(self.bin13, root / "Resources" / "libbrotlidec.1.dylib")
            r_fail = self._audit(root, "--allow-minos", "tailscale", "--allow-minos", "tailscaled")
            self.assertEqual(r_fail.returncode, 1)
            self.assertIn("MINOS", r_fail.stdout)
            self.assertIn("libbrotlidec.1.dylib", r_fail.stdout)

    def test_macos_tsv_has_no_brotli_entries(self):
        text = MACOS_TSV.read_text(encoding="utf-8")
        self.assertNotIn("brotli", text.lower())

    def test_release_workflow_enforces_minos(self):
        text = RELEASE_YML.read_text(encoding="utf-8")
        self.assertIn("NEBULAE_ENFORCE_MINOS: '1'", text)


if __name__ == "__main__":
    unittest.main()
