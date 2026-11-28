"""verify_installer.py must read the build ID of EVERY Nebulae binary in the payload
and fail unless each embeds exactly "<expected SHA>-clean".

Before this gate the installer check only audited nebulae.exe's imports; a payload
whose binary said "...-dirty" (as the published v0.2.8 installer does) passed it.
"""
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
VERIFY = REPO / "scripts" / "windows" / "verify_installer.py"
SHA = "c" * 40
OTHER = "d" * 40

spec = importlib.util.spec_from_file_location("verify_installer", VERIFY)
vi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vi)


def put(root, rel, data):
    p = Path(root) / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)


def rows_by_check(rows):
    return {c: (ok, d) for c, ok, d in rows}


class BuildIdRows(unittest.TestCase):
    def test_clean_binary_passes(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", b"MZ" + f"{SHA}-clean".encode() * 3)
            rows = rows_by_check(vi.build_id_rows(Path(d), SHA))
            self.assertTrue(rows["nebulae binaries found"][0])
            self.assertTrue(rows["build id nebulae.exe"][0])

    def test_dirty_binary_fails(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", b"MZ" + f"{SHA}-dirty".encode())
            ok, detail = rows_by_check(vi.build_id_rows(Path(d), SHA))["build id nebulae.exe"]
            self.assertFalse(ok)
            self.assertIn("-dirty", detail)

    def test_binary_of_another_commit_fails(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", f"{OTHER}-clean".encode())
            self.assertFalse(rows_by_check(vi.build_id_rows(Path(d), SHA))["build id nebulae.exe"][0])

    def test_binary_with_no_build_id_fails(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", b"MZ no id here")
            self.assertFalse(rows_by_check(vi.build_id_rows(Path(d), SHA))["build id nebulae.exe"][0])

    def test_a_payload_without_any_nebulae_binary_fails(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "resources/vlc/libvlc.dll", b"MZ")
            self.assertFalse(rows_by_check(vi.build_id_rows(Path(d), SHA))["nebulae binaries found"][0])

    def test_every_binary_is_judged_not_just_the_first(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", f"{SHA}-clean".encode())
            put(d, "resources/extra/nebulae.exe", f"{SHA}-dirty".encode())
            rows = vi.build_id_rows(Path(d), SHA)
            judged = [(c, ok) for c, ok, _ in rows if c.startswith("build id ")]
            self.assertEqual(len(judged), 2)
            self.assertEqual(sorted(ok for _, ok in judged), [False, True])

    def test_an_unnamed_executable_that_carries_a_build_id_is_flagged(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", f"{SHA}-clean".encode())
            put(d, "helper.exe", b"MZ" + f"{SHA}-clean".encode())
            rows = rows_by_check(vi.build_id_rows(Path(d), SHA))
            self.assertFalse(rows["unexpected build id in helper.exe"][0])

    def test_unrelated_dlls_without_an_id_are_ignored(self):
        with tempfile.TemporaryDirectory() as d:
            put(d, "nebulae.exe", f"{SHA}-clean".encode())
            put(d, "vlc/libvlc.dll", b"MZ" + b"0" * 64)
            rows = vi.build_id_rows(Path(d), SHA)
            self.assertEqual([c for c, _, _ in rows], ["nebulae binaries found", "build id nebulae.exe"])


class CommandLine(unittest.TestCase):
    def run_cli(self, *args):
        return subprocess.run([sys.executable, str(VERIFY), *args], capture_output=True, text=True)

    def test_expected_sha_is_required(self):
        with tempfile.TemporaryDirectory() as d:
            r = self.run_cli("--dir", d)
            self.assertEqual(r.returncode, 2)
            self.assertIn("--expected-sha", r.stderr)

    def test_expected_sha_must_be_a_full_lowercase_sha(self):
        with tempfile.TemporaryDirectory() as d:
            for bad in ("abc123", "A" * 40, "g" * 40):
                r = self.run_cli("--dir", d, "--expected-sha", bad)
                self.assertEqual(r.returncode, 2, bad)

    def test_the_report_carries_a_build_id_row_per_binary_and_a_dirty_one_fails_the_run(self):
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            put(d, "nebulae.exe", b"MZ" + f"{SHA}-dirty".encode())
            report = Path(out) / "r.json"
            r = self.run_cli("--dir", d, "--expected-sha", SHA, "--report", str(report))
            self.assertEqual(r.returncode, 1)
            rows = {x["check"]: x for x in json.loads(report.read_text())}
            self.assertEqual(rows["build id nebulae.exe"]["result"], "FAIL")
            self.assertIn("-dirty", rows["build id nebulae.exe"]["detail"])

    def test_verify_package_passes_the_head_sha(self):
        s = (REPO / "scripts" / "windows" / "verify-package.ps1").read_text()
        self.assertIn("--expected-sha $headSha", s)
        self.assertIn("(& git rev-parse HEAD).Trim()", s)


if __name__ == "__main__":
    unittest.main()
