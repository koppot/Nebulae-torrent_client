#!/usr/bin/env python3
"""build-windows-updater-test.yml signs with the production updater key, so it may
run only from release/0.2.9-rc or main, and the key stays in step-level env only.

Run: python3 -m pytest scripts/tests/test_updater_test_workflow_guard.py
"""
import re
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WF = ROOT / ".github" / "workflows" / "build-windows-updater-test.yml"
DOC = yaml.safe_load(WF.read_text(encoding="utf-8"))
ALLOWED = {"refs/heads/release/0.2.9-rc", "refs/heads/main"}


def refs_allowed_by(cond):
    """Branch refs a job condition of ==-comparisons joined by || admits."""
    if not isinstance(cond, str) or "&&" in cond:
        return None
    parts = [p.strip() for p in cond.strip().split("||")]
    refs = set()
    for p in parts:
        m = re.fullmatch(r"github\.ref == '([^']+)'", p)
        if not m:
            return None
        refs.add(m.group(1))
    return refs


class UpdaterTestWorkflowGuard(unittest.TestCase):
    def test_every_job_runs_only_from_the_release_branch_or_main(self):
        for name, job in DOC["jobs"].items():
            self.assertEqual(refs_allowed_by(job.get("if")), ALLOWED, f"job {name}: if={job.get('if')!r}")

    def test_the_production_key_is_set_only_at_step_level(self):
        self.assertNotIn("secrets.", str(DOC.get("env", "")))
        for name, job in DOC["jobs"].items():
            self.assertNotIn("secrets.", str(job.get("env", "")), name)
            self.assertNotIn("secrets.", str(job.get("if", "")), name)
        holders = [
            s.get("name")
            for job in DOC["jobs"].values()
            for s in job["steps"]
            if "TAURI_SIGNING_PRIVATE_KEY" in str(s.get("env", ""))
        ]
        self.assertEqual(len(holders), 1, holders)


if __name__ == "__main__":
    unittest.main()
