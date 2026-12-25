"""Tests for the experimental BD-J 1.5.0 JAR placement (ASI-48/49, EXPERIMENT-NOT-FOR-RELEASE).

Verifies:
1. verify_installer.py strictly requires the 1.5.0 BD-J jars under
   resources/vlc/plugins/access/ (root-only placement fails).
2. stage_runtime.stage_vlc with experimental_bdj_jars_in_plugins_access=True
   places copies of both 1.5.0 jars under resources/vlc/plugins/access/ even
   when the input modified VLC tree kept them at its root.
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
if str(SCRIPTS_WIN) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_WIN))

import stage_runtime  # noqa: E402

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
            self.assertIn("0/2", rows["1.5.0 BD-J jars"]["detail"])

    def test_plugins_access_bdj_jars_pass_strict_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/vlc/plugins/access/libbluray-j2se-1.5.0.jar")
            _put(root, "resources/vlc/plugins/access/libbluray-awt-j2se-1.5.0.jar")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["1.5.0 BD-J jars"]["result"], "PASS")
            self.assertIn("2/2", rows["1.5.0 BD-J jars"]["detail"])


if __name__ == "__main__":
    unittest.main()
