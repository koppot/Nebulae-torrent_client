#!/usr/bin/env python3
"""release.yml builds and uploads no Windows asset: windows-gnu from the Supermicro kit is Windows release truth and the MSVC build was the defective one.

Run: python3 -m pytest scripts/tests/test_release_windows_disabled.py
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


class WindowsReleaseLegIsDisabled(unittest.TestCase):
    def test_release_matrix_has_no_windows_leg(self):
        doc = load("release.yml")
        include = doc["jobs"]["build-release"]["strategy"]["matrix"]["include"]
        for leg in include:
            self.assertNotIn("windows", leg["platform"], leg)
            self.assertNotIn("windows", leg["target"], leg)
        self.assertEqual(
            sorted(leg["target"] for leg in include),
            ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu"],
        )

    def test_the_comment_names_the_reason_and_the_manual_process(self):
        body = text("release.yml")
        self.assertIn("48B", body)
        self.assertIn("windows-gnu", body)
        self.assertIn("Supermicro", body)
        self.assertIn("provenance gate", body)

    def test_no_job_in_release_yml_runs_on_a_windows_runner(self):
        doc = load("release.yml")
        for job_id, job in doc["jobs"].items():
            self.assertNotIn("windows", str(job.get("runs-on", "")).lower().replace("${{ matrix.platform }}", ""), job_id)


if __name__ == "__main__":
    unittest.main()
