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

    def test_deny_list_absent_does_not_say_present_when_all_absent(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["deny-list absent"]["result"], "PASS")
            self.assertNotIn("PRESENT:", rows["deny-list absent"]["detail"])

    def test_deny_list_absent_lists_only_present_items(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/vlc/axvlc.dll")
            rows = self._run_verify_dir(root)
            self.assertEqual(rows["deny-list absent"]["result"], "FAIL")
            self.assertIn("PRESENT: ['axvlc.dll']", rows["deny-list absent"]["detail"])
            self.assertNotIn("npvlc.dll", rows["deny-list absent"]["detail"])

    def test_manifest_cross_check_defers_to_expected_pin_for_updated_file(self):
        import csv
        import hashlib

        new_bytes = b"new-patched-content"
        new_hash = hashlib.sha256(new_bytes).hexdigest()
        old_hash = "0" * 64
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            root = t / "payload"
            _put(root, "nebulae.exe", f"{SHA}-clean".encode())
            _put(root, "resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch", new_bytes)
            _put(root, "resources/licenses/other.txt", b"changed")
            exp_path = t / "expected.json"
            exp_data = json.loads((SCRIPTS_WIN / "expected-values.json").read_text(encoding="utf-8"))
            exp_data["pinned"] = {
                "resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch": {
                    "size": len(new_bytes),
                    "sha256": new_hash,
                }
            }
            exp_path.write_text(json.dumps(exp_data), encoding="utf-8")
            mf = t / "base.csv"
            with open(mf, "w", newline="", encoding="utf-8") as f:
                w = csv.writer(f)
                w.writerow(["path", "size_pub_0.2.9", "sha256_pub", "category"])
                w.writerow(["resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch", "10", old_hash, "app resources"])
            report = t / "report.json"
            subprocess.run(
                [sys.executable, str(VERIFY), "--dir", str(root), "--expected-sha", SHA,
                 "--expected", str(exp_path), "--manifest", str(mf), "--report", str(report)],
                capture_output=True, text=True,
            )
            rows = {r["check"]: r for r in json.loads(report.read_text(encoding="utf-8"))}
            self.assertEqual(rows["pin resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch"]["result"], "PASS")
            self.assertEqual(rows["manifest cross-check"]["result"], "PASS")

            # Unpinned differing file must still FAIL manifest cross-check
            with open(mf, "a", newline="", encoding="utf-8") as f:
                csv.writer(f).writerow(["resources/licenses/other.txt", "10", old_hash, "app resources"])
            report2 = t / "report2.json"
            subprocess.run(
                [sys.executable, str(VERIFY), "--dir", str(root), "--expected-sha", SHA,
                 "--expected", str(exp_path), "--manifest", str(mf), "--report", str(report2)],
                capture_output=True, text=True,
            )
            rows2 = {r["check"]: r for r in json.loads(report2.read_text(encoding="utf-8"))}
            self.assertEqual(rows2["manifest cross-check"]["result"], "FAIL")

    def test_pin_accepts_lf_and_crlf_alt_variants(self):
        import hashlib

        lf = b"line1\nline2\n"
        crlf = b"line1\r\nline2\r\n"
        for label, payload, expect_ok in (
            ("lf", lf, True),
            ("crlf", crlf, True),
            ("tampered", b"line1\nline3\n", False),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                t = Path(tmp)
                root = t / "payload"
                _put(root, "nebulae.exe", f"{SHA}-clean".encode())
                _put(root, "resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch", payload)
                exp_path = t / "expected.json"
                exp_data = json.loads((SCRIPTS_WIN / "expected-values.json").read_text(encoding="utf-8"))
                exp_data["pinned"] = {
                    "resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch": {
                        "size": len(lf),
                        "sha256": hashlib.sha256(lf).hexdigest(),
                        "alt_size": len(crlf),
                        "alt_sha256": hashlib.sha256(crlf).hexdigest(),
                    }
                }
                exp_path.write_text(json.dumps(exp_data), encoding="utf-8")
                report = t / "report.json"
                subprocess.run(
                    [sys.executable, str(VERIFY), "--dir", str(root), "--expected-sha", SHA,
                     "--expected", str(exp_path), "--report", str(report)],
                    capture_output=True, text=True,
                )
                rows = {r["check"]: r for r in json.loads(report.read_text(encoding="utf-8"))}
                want = "PASS" if expect_ok else "FAIL"
                self.assertEqual(
                    rows["pin resources/licenses/vlc-3.0.23/patches/bluray-menu-first.patch"]["result"],
                    want,
                    f"variant={label}",
                )


if __name__ == "__main__":
    unittest.main()
