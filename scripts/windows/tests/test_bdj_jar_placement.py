"""Tests for the required BD-J 1.5.0 JAR placement (Round 31 decision, 2026-12-25).

Verifies:
1. verify_installer.py strictly requires BOTH libbluray 1.5.0 jars under
   resources/vlc/plugins/access/ AND keeps the copies under resources/vlc/.
   Root-only or plugins/access-only placement fails.
2. verify_installer.py also verifies required VLC runtime DLLs (libbluray-4.dll,
   libblend_plugin.dll, libyuvp_plugin.dll, libspudec_plugin.dll,
   libfreetype_plugin.dll).
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SCRIPTS_WIN = REPO / "scripts" / "windows"
VERIFY = SCRIPTS_WIN / "verify_installer.py"
SHA = "c" * 40


def _put(root: Path, rel: str, data: bytes = b"x") -> None:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)


class VerifyInstallerBdjJarLocation(unittest.TestCase):
    def _run_verify_dir(self, root: Path) -> dict[str, dict]:
        with tempfile.TemporaryDirectory() as out:
            report = Path(out) / "report.json"
            subprocess.run(
                [sys.executable, str(VERIFY), "--dir", str(root), "--expected-sha", SHA, "--report", str(report)],
                capture_output=True,
                text=True,
            )
            rows = json.loads(report.read_text(encoding="utf-8"))
            return {r["check"]: r for r in rows}

    def test_root_only_bdj_jars_fail_strict_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/vlc/libbluray-j2se-1.5.0.jar")
            _put(root, "resources/vlc/libbluray-awt-j2se-1.5.0.jar")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["1.5.0 BD-J jars"]["result"], "FAIL")
            self.assertIn("2/4", rows["1.5.0 BD-J jars"]["detail"])

    def test_plugins_access_only_bdj_jars_fail_without_root_copies(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/vlc/plugins/access/libbluray-j2se-1.5.0.jar")
            _put(root, "resources/vlc/plugins/access/libbluray-awt-j2se-1.5.0.jar")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["1.5.0 BD-J jars"]["result"], "FAIL")
            self.assertIn("2/4", rows["1.5.0 BD-J jars"]["detail"])

    def test_both_locations_pass_strict_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/vlc/plugins/access/libbluray-j2se-1.5.0.jar")
            _put(root, "resources/vlc/plugins/access/libbluray-awt-j2se-1.5.0.jar")
            _put(root, "resources/vlc/libbluray-j2se-1.5.0.jar")
            _put(root, "resources/vlc/libbluray-awt-j2se-1.5.0.jar")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["1.5.0 BD-J jars"]["result"], "PASS")
            self.assertIn("4/4", rows["1.5.0 BD-J jars"]["detail"])

    def test_required_vlc_runtime_dlls_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            for rel in (
                "libbluray-4.dll",
                "plugins/video_filter/libblend_plugin.dll",
                "plugins/video_chroma/libyuvp_plugin.dll",
                "plugins/codec/libspudec_plugin.dll",
            ):
                _put(root, f"resources/vlc/{rel}")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["required VLC runtime DLLs"]["result"], "FAIL")
            self.assertIn("libfreetype_plugin.dll", rows["required VLC runtime DLLs"]["detail"])

            _put(root, "resources/vlc/plugins/text_renderer/libfreetype_plugin.dll")
            rows2 = self._run_verify_dir(root)
            self.assertEqual(rows2["required VLC runtime DLLs"]["result"], "PASS")
            self.assertIn("5/5", rows2["required VLC runtime DLLs"]["detail"])


if __name__ == "__main__":
    unittest.main()
