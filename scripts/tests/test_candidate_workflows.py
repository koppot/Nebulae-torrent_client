#!/usr/bin/env python3
"""Round 5 item 13: the candidate workflows build exactly the requested SHA from
a clean tree, check the embedded build ID of what they produced and mark the
output as not-a-release; verify-delivered-package.sh takes the delivered paths
and the approved SHA explicitly and runs the provenance gate on them.

Run: python3 -m pytest scripts/tests/test_candidate_workflows.py
"""
import subprocess
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WF = ROOT / ".github" / "workflows"


def load(name):
    return yaml.safe_load((WF / name).read_text(encoding="utf-8"))


def text(name):
    return (WF / name).read_text(encoding="utf-8")


def step(doc, job, name):
    for s in doc["jobs"][job]["steps"]:
        if s.get("name") == name:
            return s
    raise AssertionError(f"step {name!r} not found in job {job!r}")


def step_names(doc, job):
    return [s.get("name") for s in doc["jobs"][job]["steps"]]


class CandidateBuild(unittest.TestCase):
    """candidate-build.yml: builds the agreed candidate for agent verification."""

    def setUp(self):
        self.doc = load("candidate-build.yml")
        self.text = text("candidate-build.yml")

    def test_the_ref_input_is_validated_as_an_exact_sha_before_any_build(self):
        s = step(self.doc, "plan", "Require an exact 40-character source SHA")
        self.assertIn("^[0-9a-f]{40}$", s["run"])
        self.assertIn("exit 1", s["run"])
        self.assertEqual(s["env"]["REF"], "${{ github.event.inputs.ref }}")
        desc = self.doc[True]["workflow_dispatch"]["inputs"]["ref"]["description"]
        self.assertIn("40-character", desc)
        self.assertIn("refused", desc)

    def test_the_checkout_must_resolve_to_the_requested_sha_and_be_clean(self):
        s = step(self.doc, "build-candidate", "Record source identity")
        run = s["run"]
        self.assertIn('if [ "$HEAD_SHA" != "$CANDIDATE_REF" ]', run)
        self.assertIn("exit 1", run)
        self.assertIn("git status --porcelain", run)
        self.assertIn("fresh checkout is not clean", run)
        self.assertIn("GIT_STATUS_BEFORE=", run)

    def test_a_dirty_windows_tree_before_compilation_is_fatal_not_a_warning(self):
        for s in self.doc["jobs"]["build-candidate"]["steps"]:
            run = s.get("run") or ""
            if "Verifying git status --porcelain before build" in run:
                self.assertIn("throw", run)
                self.assertNotIn("WARNING", run)
                return
        self.fail("the pre-build porcelain step is gone")

    def test_the_appimage_leg_stages_outside_the_checkout(self):
        s = step(self.doc, "build-candidate", "Build Linux AppImage without engine resources")
        self.assertIn("runner.temp", s["run"])
        self.assertIn("git restore -- src-tauri/resources/engine/.gitkeep", s["run"])
        for gone in ("src-tauri/transmission-staging-appimage",
                     "src-tauri/vlc-staging-appimage",
                     "src-tauri/jre-staging-appimage"):
            self.assertNotIn(gone, self.text, f"{gone} dirties the worktree")

    def test_the_tree_is_checked_clean_after_the_build(self):
        names = step_names(self.doc, "build-candidate")
        after = names.index("Verify clean worktree after the build (L-064 b)")
        upload = names.index("Upload candidate artifacts")
        self.assertLess(after, upload)
        s = step(self.doc, "build-candidate", "Verify clean worktree after the build (L-064 b)")
        self.assertIn("git status --porcelain", s["run"])
        self.assertIn("exit 1", s["run"])
        self.assertIn("GIT_STATUS_AFTER=", s["run"])

    def test_the_embedded_build_id_is_checked_before_upload(self):
        names = step_names(self.doc, "build-candidate")
        pre = names.index("Embedded build ID pre-check (L-064 a) and non-release marker")
        upload = names.index("Upload candidate artifacts")
        self.assertLess(pre, upload)
        s = step(self.doc, "build-candidate", "Embedded build ID pre-check (L-064 a) and non-release marker")
        run = s["run"]
        self.assertIn("python3 - scripts/verify-release-provenance.py", run)
        self.assertIn('"$CANDIDATE_SHA"', run)
        self.assertIn("vrp.check_asset(asset, sha, errs)", run)
        self.assertIn("sys.exit(1 if errs else 0)", run)
        self.assertIn("no binary-bearing asset was produced", run)
        self.assertIn("NOT-A-RELEASE-ASSET.txt", run)
        self.assertIn("NOT A RELEASE ASSET", run)
        up = step(self.doc, "build-candidate", "Upload candidate artifacts")
        self.assertIn("NOT-A-RELEASE-ASSET.txt", up["with"]["path"])
        self.assertEqual(up["with"]["if-no-files-found"], "error")
        self.assertNotIn("if-no-files-found: warn", self.text)


if __name__ == "__main__":
    unittest.main()
