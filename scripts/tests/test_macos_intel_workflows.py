#!/usr/bin/env python3
"""The Intel (x86_64) macOS legs: native runner, Intel daemon, GeoIP, headless smoke; arm64 legs unchanged.

Run: python3 -m pytest scripts/tests/test_macos_intel_workflows.py
"""
import os
import platform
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
INTEL = "matrix.target == 'x86_64-apple-darwin'"
ARM = "matrix.target == 'aarch64-apple-darwin'"
# workflow file -> job id
JOBS = {"release.yml": "build-release", "candidate-build.yml": "build-candidate", "build-test.yml": None}


def load(name):
    return yaml.safe_load((WF / name).read_text(encoding="utf-8"))


def job_of(name):
    doc = load(name)
    jid = JOBS[name] or next(j for j, v in doc["jobs"].items() if "strategy" in v and "macos" in str(v["strategy"]).lower())
    return doc["jobs"][jid]


def step(name, prefix):
    return next((s for s in job_of(name)["steps"] if str(s.get("name", "")).startswith(prefix)), None)


def legs(name):
    job = job_of(name)
    m = job["strategy"]["matrix"]
    if isinstance(m, str):  # candidate-build: the plan job emits the matrix
        text = (WF / name).read_text()
        return {"macos-x64": "macos-15-intel" if '"macos-x64": {"platform": "macos-15-intel"' in text else "other"}
    return {i["target"]: i["platform"] for i in m["include"] if "apple-darwin" in i["target"]}


class IntelRunsOnNativeIntelRunner(unittest.TestCase):
    def test_release_and_build_test_legs(self):
        for name in ("release.yml", "build-test.yml"):
            with self.subTest(name):
                self.assertEqual(legs(name), {"aarch64-apple-darwin": "macos-latest", "x86_64-apple-darwin": "macos-15-intel"})

    def test_candidate_plan_uses_the_intel_runner_for_macos_x64_only(self):
        text = (WF / "candidate-build.yml").read_text()
        self.assertIn('"macos-x64": {"platform": "macos-15-intel", "target": "x86_64-apple-darwin"', text)
        self.assertIn('"macos-arm64": {"platform": "macos-latest", "target": "aarch64-apple-darwin"', text)

    def test_no_macos_leg_for_x86_64_remains_on_an_arm64_runner(self):
        for name in JOBS:
            text = (WF / name).read_text()
            self.assertNotIn("macos-latest'\n            target: 'x86_64-apple-darwin'", text)


class IntelDaemon(unittest.TestCase):
    def test_arm64_daemon_step_is_arm64_only_and_unchanged(self):
        for name in JOBS:
            with self.subTest(name):
                s = step(name, "Bundle transmission-daemon engine (macOS)")
                self.assertEqual(s["if"], f"runner.os == 'macOS' && {ARM}")
                self.assertNotIn("env", s)
                self.assertEqual(s["run"].strip(), "./scripts/bundle-macos-transmission.sh")

    def test_intel_daemon_step_requires_x86_64(self):
        for name in JOBS:
            with self.subTest(name):
                s = step(name, "Bundle transmission-daemon engine (macOS Intel")
                self.assertIsNotNone(s)
                self.assertEqual(s["if"], f"runner.os == 'macOS' && {INTEL}")
                self.assertEqual(s["env"], {"NEBULAE_TARGET_ARCH": "x86_64"})
                self.assertEqual(s["run"].strip(), "./scripts/bundle-macos-transmission.sh")


class IntelGeoIp(unittest.TestCase):
    def test_geo_step_for_every_macos_leg_in_release_and_candidate(self):
        for name in ("release.yml", "candidate-build.yml"):
            with self.subTest(name):
                s = step(name, "Fetch and verify locked GeoIP databases (macOS)")
                self.assertIsNotNone(s)
                self.assertEqual(s["if"], "runner.os == 'macOS'")
                self.assertIn("fetch-geo-assets.sh", s["run"])
                self.assertEqual(list(s["env"]), ["GEO_ASSETS_TOKEN"])
                names = [x.get("name") for x in job_of(name)["steps"]]
                self.assertLess(names.index(s["name"]), names.index("Build Tauri Application"))

    def test_geo_step_covers_both_macos_legs(self):
        # The verify gate requires geo in every package (rules page 2026-11-27),
        # so the arm64 leg must fetch too: at 9514b2e the built arm64 app failed
        # the gate with missing GeoLite2-*.mmdb.
        for name in ("release.yml", "candidate-build.yml"):
            geo = [s for s in job_of(name)["steps"] if "fetch-geo-assets.sh" in str(s.get("run", "")) and "macOS" in str(s.get("name"))]
            self.assertEqual([s["name"] for s in geo], ["Fetch and verify locked GeoIP databases (macOS)"])
            self.assertEqual([s["if"] for s in geo], ["runner.os == 'macOS'"])


class IntelSmoke(unittest.TestCase):
    def test_smoke_runs_after_verify_and_is_blocking(self):
        for name in JOBS:
            with self.subTest(name):
                s = step(name, "Headless smoke check (macOS Intel")
                self.assertIsNotNone(s)
                self.assertEqual(s["if"], f"runner.os == 'macOS' && {INTEL}")
                self.assertNotIn("continue-on-error", s)
                self.assertNotIn("|| true", s["run"])
                self.assertIn('./scripts/macos/smoke-headless.sh "$APP_DIR" --arch x86_64', s["run"])
                names = [x.get("name") for x in job_of(name)["steps"]]
                build = names.index("Build Tauri Application")
                self.assertGreater(names.index(s["name"]), build)

    def test_candidate_intel_verification_is_blocking(self):
        s = step("candidate-build.yml", "Verify the macOS app bundle")
        self.assertNotIn("continue-on-error", s)
        self.assertIn("--expect-arch x86_64", s["run"])


class ProductionSecretsStayStepLevel(unittest.TestCase):
    def test_no_job_level_production_secret_and_intel_steps_do_not_read_one(self):
        for name in JOBS:
            with self.subTest(name):
                job = job_of(name)
                self.assertFalse([k for k, v in (job.get("env") or {}).items() if any(p in str(v) for p in PRODUCTION_SECRETS)])
                for st in job["steps"]:
                    if "Intel" in str(st.get("name")):
                        self.assertFalse(any(p in yaml.safe_dump(st) for p in PRODUCTION_SECRETS), st["name"])

    def test_candidate_workflow_has_no_production_secret_and_uses_candidate_mode(self):
        text = (WF / "candidate-build.yml").read_text()
        for p in PRODUCTION_SECRETS:
            self.assertNotIn("secrets." + p, text)
        self.assertIn("verify-release-provenance.py --candidate", text)
        self.assertIn("NOT-A-RELEASE-ASSET", text)


@unittest.skipUnless(sys.platform == "darwin", "macOS only")
class TransmissionScriptArchGuard(unittest.TestCase):
    SCRIPT = ROOT / "scripts" / "bundle-macos-transmission.sh"

    def run_in_sandbox(self, arch):
        host = platform.machine()
        with tempfile.TemporaryDirectory(prefix="nebulae_tr_") as d:
            d = Path(d)
            (d / "scripts").mkdir()
            shutil.copy(self.SCRIPT, d / "scripts" / self.SCRIPT.name)
            stub = d / "bin"
            stub.mkdir()
            (stub / "curl").write_text("#!/bin/sh\nexit 22\n")
            (stub / "curl").chmod(0o755)
            env = dict(os.environ, NEBULAE_TARGET_ARCH=arch, PATH=f"{stub}:{os.environ['PATH']}")
            r = subprocess.run(["bash", str(d / "scripts" / self.SCRIPT.name), str(d / "out")], cwd=d, capture_output=True,
                               text=True, env=env, timeout=60)
            return host, r, d

    def test_refuses_a_host_of_another_architecture_before_anything_is_created(self):
        other = "x86_64" if platform.machine() == "arm64" else "arm64"
        _, r, d = self.run_in_sandbox(other)
        self.assertEqual(r.returncode, 1)
        self.assertIn(f"must be {other} but this machine is {platform.machine()}", r.stderr)
        self.assertFalse((d / "src-tauri").exists(), "no staging directory may be created")

    def test_refuses_an_unknown_arch_value(self):
        _, r, _ = self.run_in_sandbox("ppc")
        self.assertEqual(r.returncode, 1)
        self.assertIn("must be arm64 or x86_64", r.stderr)

    def test_staged_binary_architecture_is_checked(self):
        body = self.SCRIPT.read_text()
        i = body.index('cp -L "$DAEMON_BIN"')
        self.assertIn('lipo -archs "$TARGET_DIR/transmission-daemon"', body[i:i + 400])
        self.assertLess(body.index('lipo -archs "$TARGET_DIR/transmission-daemon"'), body.index('python3 "$SCRIPT_DIR/relocate-macos-dylibs.py"'))


if __name__ == "__main__":
    unittest.main()
