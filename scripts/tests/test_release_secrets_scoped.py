#!/usr/bin/env python3
"""Production signing and updater secrets are set only on the step that needs them; candidate workflows get none and disable updater artifacts.

Run: python3 -m pytest scripts/tests/test_release_secrets_scoped.py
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


class SecretsAreStepScoped(unittest.TestCase):
    def test_no_workflow_exposes_a_production_secret_at_workflow_or_job_level(self):
        offenders = []
        for name in all_workflows():
            doc = load(name)
            for k, v in (doc.get("env") or {}).items():
                if uses_production_secret(v):
                    offenders.append(f"{name}: workflow env {k}")
            for job_id, job in doc["jobs"].items():
                for k, v in (job.get("env") or {}).items():
                    if uses_production_secret(v):
                        offenders.append(f"{name}: job {job_id} env {k}")
        self.assertEqual(offenders, [])

    def test_release_steps_that_sign_carry_the_key_themselves(self):
        doc = load("release.yml")
        needing = 0
        for s in steps(doc, "build-release"):
            run = s.get("run") or ""
            if "tauri build" in run or "tauri signer sign" in run or "TAURI_SIGNING_PRIVATE_KEY" in run:
                needing += 1
                env = s.get("env") or {}
                self.assertTrue(uses_production_secret(env.get("TAURI_SIGNING_PRIVATE_KEY")), s.get("name"))
                self.assertTrue(
                    uses_production_secret(env.get("TAURI_SIGNING_PRIVATE_KEY_PASSWORD")), s.get("name"))
        self.assertGreaterEqual(needing, 5, "the lint must see the build and signing steps")

    def test_release_steps_that_do_not_sign_do_not_receive_the_key(self):
        doc = load("release.yml")
        for s in steps(doc, "build-release"):
            run = s.get("run") or ""
            if "tauri build" in run or "tauri signer sign" in run or "TAURI_SIGNING_PRIVATE_KEY" in run:
                continue
            for k, v in (s.get("env") or {}).items():
                if k.startswith("TAURI_SIGNING"):
                    self.fail(f"step {s.get('name')!r} does not sign but receives {k}")

    def test_signpath_token_only_reaches_the_detect_step_and_the_signing_actions(self):
        doc = load("release.yml")
        for s in steps(doc, "build-release"):
            env_has = "SIGNPATH_API_TOKEN" in (s.get("env") or {})
            if env_has:
                self.assertEqual(s["name"], "Detect signing provider configuration")

    def test_candidate_workflows_have_no_production_secret_anywhere(self):
        for name in CANDIDATE_WORKFLOWS:
            body = text(name)
            for secret in PRODUCTION_SECRETS:
                self.assertNotIn(f"secrets.{secret}", body, f"{name} references secrets.{secret}")
                self.assertNotIn(f"secrets.{secret}_PASSWORD", body, name)

    def test_candidate_builds_disable_updater_artifacts_so_no_key_is_needed(self):
        conf = json.loads((ROOT / "src-tauri" / "tauri.no-updater.conf.json").read_text())
        self.assertIs(conf["bundle"]["createUpdaterArtifacts"], False)
        for name, job_id in (("candidate-build.yml", "build-candidate"), ("build-test.yml", "build-test")):
            doc = load(name)
            job = doc["jobs"][job_id]
            builds = [s for s in job["steps"] if "pnpm tauri build" in (s.get("run") or "")]
            self.assertGreaterEqual(len(builds), 2, name)
            for s in builds:
                for line in s["run"].splitlines():
                    if "pnpm tauri build" in line:
                        self.assertIn("--config src-tauri/tauri.no-updater.conf.json", line, f"{name}: {line}")
            self.assertNotIn("tauri signer sign", text(name))

    def test_updater_test_workflow_scopes_its_key_to_the_build_step(self):
        doc = load("build-windows-updater-test.yml")
        for s in steps(doc, "build-windows"):
            env = s.get("env") or {}
            has = any(k.startswith("TAURI_SIGNING") for k in env)
            self.assertEqual(has, s.get("name") == "Build Tauri Application with test-updater feature", s.get("name"))


if __name__ == "__main__":
    unittest.main()
