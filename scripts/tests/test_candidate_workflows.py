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

class WindowsCandidate(unittest.TestCase):
    """windows-candidate.yml: unsigned NSIS candidate built on a Windows runner."""

    def setUp(self):
        self.doc = load("windows-candidate.yml")
        self.text = text("windows-candidate.yml")
        self.job = "windows-candidate"

    def test_the_expected_sha_input_is_required_and_validated(self):
        inputs = self.doc[True]["workflow_dispatch"]["inputs"]
        self.assertTrue(inputs["expected_sha"]["required"])
        self.assertIn("40-character", inputs["expected_sha"]["description"])
        s = step(self.doc, self.job, "Require an exact 40-character source SHA")
        self.assertIn("^[0-9a-f]{40}$", s["run"])
        self.assertIn("exit 1", s["run"])

    def test_the_checkout_is_the_requested_sha_and_clean(self):
        names = step_names(self.doc, self.job)
        want = names.index("Require an exact 40-character source SHA")
        co = names.index("Checkout repository (exact SHA)")
        verify = names.index("Verify the checkout is exactly the requested SHA and clean")
        self.assertLess(want, co)
        self.assertLess(co, verify)
        self.assertEqual(step(self.doc, self.job, "Checkout repository (exact SHA)")["with"]["ref"],
                         "${{ inputs.expected_sha }}")
        run = step(self.doc, self.job, "Verify the checkout is exactly the requested SHA and clean")["run"]
        self.assertIn('"$HEAD_SHA" != "${{ inputs.expected_sha }}"', run)
        self.assertIn("git status --porcelain", run)
        self.assertIn("exit 1", run)

    def test_no_tracked_file_is_rewritten_so_the_build_id_stays_clean(self):
        self.assertNotIn("rm -rf src-tauri/resources", self.text)
        self.assertNotIn("createUpdaterArtifacts set to false", self.text)
        s = step(self.doc, self.job, "Copy staged resources to src-tauri/resources")
        self.assertIn('cp -r "$NEBULAE_STAGE/resources/." src-tauri/resources/', s["run"])
        build = step(self.doc, self.job, "Build NSIS installer (Tauri bundler 2.10.2; builds Rust internally)")
        lines = [ln for ln in build["run"].splitlines() if "pnpm tauri build" in ln]
        self.assertEqual(len(lines), 1)
        self.assertIn("--config '{\"bundle\":{\"createUpdaterArtifacts\":false}}'", lines[0])
        self.assertNotIn("#", lines[0].split("--config")[0], "the --config override is commented out")

    def test_the_tree_is_checked_clean_before_and_after_compilation(self):
        names = step_names(self.doc, self.job)
        before = names.index("Verify clean worktree before compilation (L-064 b)")
        build = names.index("Build NSIS installer (Tauri bundler 2.10.2; builds Rust internally)")
        after = names.index("Verify clean worktree after the build (L-064 b)")
        self.assertLess(before, build)
        self.assertLess(build, after)
        for name in (names[before], names[after]):
            run = step(self.doc, self.job, name)["run"]
            self.assertIn("git status --porcelain", run)
            self.assertIn("exit 1", run)

    def test_the_embedded_build_id_is_checked_before_upload(self):
        names = step_names(self.doc, self.job)
        pre = names.index("Embedded build ID pre-check (L-064 a) and non-release marker")
        upload = names.index("Upload candidate artifacts")
        self.assertLess(pre, upload)
        run = step(self.doc, self.job, "Embedded build ID pre-check (L-064 a) and non-release marker")["run"]
        self.assertIn('python3 - scripts/verify-release-provenance.py "${{ inputs.expected_sha }}" artifacts/nebulae.exe', run)
        self.assertIn("vrp.check_asset(asset, sha, errs)", run)
        self.assertIn("sys.exit(1 if errs else 0)", run)
        self.assertIn("NOT A RELEASE ASSET", run)
        up = step(self.doc, self.job, "Upload candidate artifacts")
        self.assertEqual(up["with"]["if-no-files-found"], "error")
        self.assertNotIn("if-no-files-found: warn", self.text)

class DeliveredPackage(unittest.TestCase):
    """scripts/verify-delivered-package.sh: post-delivery gate."""

    SCRIPT = ROOT / "scripts" / "verify-delivered-package.sh"

    def run_script(self, *args):
        return subprocess.run(["bash", str(self.SCRIPT), *args],
                              capture_output=True, text=True, timeout=30)

    def test_missing_arguments_are_refused_with_a_usage_message(self):
        for args in ((), ("a.dmg",), ("a.dmg", "b.tar.gz"), ("a.dmg", "b.tar.gz", "c" * 40)):
            r = self.run_script(*args)
            self.assertNotEqual(r.returncode, 0, args)
            self.assertIn("usage:", r.stderr + r.stdout, args)

    def test_no_stale_default_path_remains(self):
        body = self.SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("/Users/dev", body)
        self.assertNotIn("Nebulae-0.2.5", body)
        for n in (1, 2, 3, 4):
            self.assertIn(f"${{{n}:?usage:", body)

    def test_the_provenance_gate_runs_on_the_app_binaries_and_the_updater_tarball(self):
        body = self.SCRIPT.read_text(encoding="utf-8")
        gate = body.index('verify-release-provenance.py" --sha "$APPROVED_SHA" --record "$BUILD_RECORD"')
        banner = body.index("ALL POST-DELIVERY VERIFICATION GATE CHECKS PASSED")
        self.assertLess(gate, banner)
        self.assertIn('"${PROV_BINS[@]}" "$UPDATER_PATH"', body)
        self.assertIn('|| fail "Release provenance gate failed for $APPROVED_SHA"', body)

class BuildTestWorkflow(unittest.TestCase):
    """build-test.yml: test builds stay workflow artifacts, never release assets."""

    def setUp(self):
        self.doc = load("build-test.yml")
        self.text = text("build-test.yml")

    def test_no_release_mutation_remains(self):
        self.assertNotIn("gh release", self.text)
        self.assertEqual(self.doc["jobs"]["build-test"]["permissions"]["contents"], "read")
        self.assertNotIn("manifest", self.doc["jobs"])

    def test_output_is_marked_not_a_release_and_uploaded_as_artifact(self):
        names = step_names(self.doc, "build-test")
        mark = names.index("Mark as non-release test build")
        upload = names.index("Upload test-build artifacts (workflow artifact only)")
        self.assertLess(mark, upload)
        run = step(self.doc, "build-test", "Mark as non-release test build")["run"]
        self.assertIn("NOT A RELEASE ASSET", run)
        self.assertIn("artifacts/NOT-A-RELEASE-ASSET.txt", run)
        up = step(self.doc, "build-test", "Upload test-build artifacts (workflow artifact only)")
        self.assertTrue(up["with"]["name"].startswith("NOT-A-RELEASE-"))
        self.assertEqual(up["with"]["if-no-files-found"], "error")

class WindowsUpdaterTestWorkflow(unittest.TestCase):
    """build-windows-updater-test.yml: updater test installers stay workflow artifacts."""

    def setUp(self):
        self.doc = load("build-windows-updater-test.yml")
        self.text = text("build-windows-updater-test.yml")

    def test_no_release_mutation_remains(self):
        self.assertNotIn("gh release", self.text)
        self.assertEqual(self.doc["jobs"]["build-windows"]["permissions"]["contents"], "read")

    def test_output_is_marked_not_a_release_and_uploaded_as_artifact(self):
        names = step_names(self.doc, "build-windows")
        mark = names.index("Mark as non-release test build")
        upload = names.index("Upload Artifacts to Run")
        self.assertLess(mark, upload)
        run = step(self.doc, "build-windows", "Mark as non-release test build")["run"]
        self.assertIn("NOT A RELEASE ASSET", run)
        up = step(self.doc, "build-windows", "Upload Artifacts to Run")
        self.assertTrue(up["with"]["name"].startswith("NOT-A-RELEASE-"))
        self.assertEqual(up["with"]["if-no-files-found"], "error")


if __name__ == "__main__":
    unittest.main()
