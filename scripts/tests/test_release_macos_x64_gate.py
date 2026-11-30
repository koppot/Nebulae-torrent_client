#!/usr/bin/env python3
"""The macOS verification step is blocking and the x86_64 leg fails when any Mach-O file is not x86_64 only.

Run: python3 -m pytest scripts/tests/test_release_macos_x64_gate.py
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WF = ROOT / ".github" / "workflows"
PRODUCTION_SECRETS = ("TAURI_SIGNING_PRIVATE_KEY", "SIGNPATH_API_TOKEN")
CANDIDATE_WORKFLOWS = ("candidate-build.yml", "build-test.yml", "windows-candidate.yml")


def load(name):
    return yaml.safe_load((WF / name).read_text(encoding="utf-8"))


def text(name):
    return (WF / name).read_text(encoding="utf-8")


def all_workflows():
    return sorted(p.name for p in WF.glob("*.yml"))


def uses_production_secret(value):
    return isinstance(value, str) and "secrets." in value and any(s in value for s in PRODUCTION_SECRETS)


def steps(doc, job):
    return doc["jobs"][job]["steps"]


class MacosX64IsBlockingAndArchChecked(unittest.TestCase):
    def verify_step(self, name):
        doc = load(name)
        job = "build-release" if name == "release.yml" else "build-candidate"
        return next(s for s in steps(doc, job) if s.get("name") == "Verify the macOS app bundle")

    def test_release_verification_is_blocking_for_every_leg(self):
        s = self.verify_step("release.yml")
        self.assertNotIn("continue-on-error", s)
        self.assertIn("--expect-arch x86_64", s["run"])
        self.assertIn("x86_64-apple-darwin", s["run"])
        self.assertNotIn("|| true", s["run"])

    def test_verify_script_calls_the_arch_gate_and_fails_on_it(self):
        body = (ROOT / "scripts" / "verify-macos-app.sh").read_text()
        i = body.index('bash "$SCRIPT_DIR/check-macos-app-arch.sh"')
        self.assertIn("status=1", body[i:i + 400])
        self.assertIn("--expect-arch", body)


@unittest.skipUnless(sys.platform == "darwin" and shutil.which("clang") and shutil.which("lipo"),
                     "builds real thin and universal Mach-O fixtures")
class ArchGateBehaviour(unittest.TestCase):
    GATE = ROOT / "scripts" / "check-macos-app-arch.sh"
    VERIFY = ROOT / "scripts" / "verify-macos-app.sh"

    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="nebulae_arch_gate_"))
        src = cls.tmp / "t.c"
        src.write_text("int main(void){return 0;}\n")
        cls.bins = {}
        for arch in ("x86_64", "arm64"):
            out = cls.tmp / f"bin-{arch}"
            r = subprocess.run(["clang", "-arch", arch, "-o", str(out), str(src)], capture_output=True, text=True)
            if r.returncode != 0:
                raise unittest.SkipTest(f"cannot build {arch} fixture: {r.stderr[:200]}")
            cls.bins[arch] = out
        uni = cls.tmp / "bin-universal"
        subprocess.run(["lipo", "-create", str(cls.bins["x86_64"]), str(cls.bins["arm64"]), "-output", str(uni)],
                       check=True)
        cls.bins["universal"] = uni

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def tree(self, files):
        root = Path(tempfile.mkdtemp(dir=self.tmp, prefix="app_"))
        for rel, kind in files.items():
            dest = root / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            if kind == "text":
                dest.write_text("not a mach-o file\n")
            else:
                shutil.copy(self.bins[kind], dest)
        return root

    def gate(self, root, arch):
        return subprocess.run(["bash", str(self.GATE), str(root), arch], capture_output=True, text=True, timeout=60)

    def test_all_x86_64_passes_for_x86_64(self):
        root = self.tree({"Contents/MacOS/nebulae": "x86_64", "Contents/Resources/lib/a.dylib": "x86_64",
                          "Contents/Resources/readme.txt": "text"})
        r = self.gate(root, "x86_64")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("all 2 Mach-O files are x86_64 only", r.stdout)

    def test_an_arm64_file_in_an_x86_64_app_fails_and_is_named(self):
        root = self.tree({"Contents/MacOS/nebulae": "x86_64", "Contents/Resources/engine/vlc": "arm64"})
        r = self.gate(root, "x86_64")
        self.assertEqual(r.returncode, 1)
        self.assertIn("Contents/Resources/engine/vlc", r.stderr)

    def test_a_universal_file_fails_for_x86_64(self):
        root = self.tree({"Contents/MacOS/nebulae": "x86_64", "Contents/Resources/u": "universal"})
        r = self.gate(root, "x86_64")
        self.assertEqual(r.returncode, 1)
        self.assertIn("x86_64 arm64", r.stderr)

    def test_an_arm64_app_fails_the_x86_64_gate(self):
        root = self.tree({"Contents/MacOS/nebulae": "arm64"})
        self.assertEqual(self.gate(root, "x86_64").returncode, 1)
        self.assertEqual(self.gate(root, "arm64").returncode, 0)

    def test_a_tree_with_no_mach_o_file_fails(self):
        root = self.tree({"Contents/Resources/readme.txt": "text"})
        r = self.gate(root, "x86_64")
        self.assertEqual(r.returncode, 1)
        self.assertIn("no Mach-O file found", r.stderr)

    def test_bad_arguments_are_refused(self):
        root = self.tree({"Contents/MacOS/nebulae": "x86_64"})
        self.assertEqual(self.gate(root, "ppc").returncode, 2)
        self.assertEqual(subprocess.run(["bash", str(self.GATE)], capture_output=True, text=True).returncode, 2)

    def test_verify_script_refuses_a_bad_expect_arch_value(self):
        root = self.tree({"Contents/MacOS/nebulae": "x86_64"})
        (root / "Contents" / "Info.plist").write_text("x")
        r = subprocess.run(["bash", str(self.VERIFY), str(root), "--expect-arch", "ppc"],
                           capture_output=True, text=True, timeout=60)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("--expect-arch must be arm64 or x86_64", r.stderr)


if __name__ == "__main__":
    unittest.main()
