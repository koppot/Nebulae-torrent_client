#!/usr/bin/env python3
"""Intel builds are recorded as headless-smoke-only, the provenance gate refuses an Intel build without it,
and the release notes say the Intel runtime is unverified.

Run: python3 -m pytest scripts/tests/test_intel_record_and_notes.py
"""
import copy
import importlib.util
import json
import os
import re
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "verify-release-provenance.py"
spec = importlib.util.spec_from_file_location("vrp", SCRIPT)
vrp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vrp)

SHA = "b" * 40
GOOD = {"sha": SHA, "fresh_clone": True, "git_status_before": "", "git_status_after": "",
        "gates": {"baseline_comparison": "passed", "package_manifest": "passed"}, "unverified_items": []}
INTEL = {"arch": "x86_64", "runtime_tested": "headless-smoke-only"}
SENTENCE = ("macOS Intel (x86_64): runtime UNVERIFIED on Intel. This build was build-verified and "
            "headless-smoke-checked only and has not been run on Intel hardware.")


def rec(**kw):
    r = copy.deepcopy(GOOD)
    r.update(kw)
    return r


def errors(record, assets=(), candidate=False):
    return vrp.verify(SHA, list(assets), record, record_only=not assets, candidate=candidate)


class ReleaseRecord(unittest.TestCase):
    def test_x86_64_record_with_headless_smoke_only_passes(self):
        self.assertEqual(errors(rec(**INTEL)), [])

    def test_x86_64_record_without_runtime_tested_is_refused(self):
        errs = errors(rec(arch="x86_64"))
        self.assertTrue(any("runtime_tested" in e for e in errs), errs)

    def test_x86_64_record_claiming_a_tested_runtime_is_refused(self):
        for value in ("passed", "tested", "", None, True):
            with self.subTest(value):
                errs = errors(rec(arch="x86_64", runtime_tested=value))
                self.assertTrue(any("headless-smoke-only" in e for e in errs), errs)

    def test_unknown_or_missing_arch_in_an_entry_is_refused(self):
        self.assertTrue(errors(rec(runtime_tested="headless-smoke-only")))
        self.assertTrue(errors(rec(arch="ppc", runtime_tested="x")))

    def test_builds_list_covers_both_architectures(self):
        ok = rec(builds=[{"arch": "arm64"}, dict(INTEL)])
        self.assertEqual(errors(ok), [])
        bad = rec(builds=[{"arch": "arm64"}, {"arch": "x86_64"}])
        self.assertTrue(any("runtime_tested" in e for e in errors(bad)))
        self.assertTrue(errors(rec(builds="x86_64")))
        self.assertTrue(errors(rec(builds=["x86_64"])))

    def test_old_records_without_arch_still_pass_when_no_intel_asset_is_given(self):
        self.assertEqual(errors(copy.deepcopy(GOOD)), [])

    def test_intel_asset_needs_an_x86_64_entry(self):
        with tempfile.TemporaryDirectory() as d:
            asset = Path(d) / "Nebulae-macOS-x64.dmg-app.zip"
            with zipfile.ZipFile(asset, "w") as z:
                z.writestr("Nebulae.app/Contents/MacOS/nebulae", b"\xcf\xfa" + (SHA + "-clean").encode())
            errs = errors(copy.deepcopy(GOOD), [asset])
            self.assertTrue(any("no x86_64 build entry" in e for e in errs), errs)
            errs = errors(rec(builds=[{"arch": "arm64"}]), [asset])
            self.assertTrue(any("no x86_64 build entry" in e for e in errs), errs)
            self.assertEqual(errors(rec(**INTEL), [asset]), [])
            arm = Path(d) / "Nebulae-macOS-arm64.dmg-app.zip"
            arm.write_bytes(asset.read_bytes())
            self.assertEqual(errors(copy.deepcopy(GOOD), [arm]), [])

    def test_candidate_record_follows_the_same_rule(self):
        cand = {"marker": "NOT-A-RELEASE-ASSET", "sha": SHA}
        self.assertEqual(errors(dict(cand), candidate=True), [])
        self.assertEqual(errors({**cand, **INTEL}, candidate=True), [])
        self.assertTrue(errors({**cand, "arch": "x86_64"}, candidate=True))

    def test_release_mode_still_refuses_a_candidate_record_even_with_intel_fields(self):
        errs = errors({"marker": "NOT-A-RELEASE-ASSET", "sha": SHA, **INTEL})
        self.assertTrue(any("candidate" in e for e in errs), errs)


class CandidateWorkflowWritesTheFields(unittest.TestCase):
    def record_snippet(self):
        doc = yaml.safe_load((ROOT / ".github" / "workflows" / "candidate-build.yml").read_text())
        run = next(s["run"] for s in doc["jobs"]["build-candidate"]["steps"]
                   if str(s.get("name", "")).startswith("Embedded build ID pre-check"))
        lines = run.splitlines()
        start = next(i for i, l in enumerate(lines) if l.strip().startswith("ARCH_FIELDS="))
        end = next(i for i, l in enumerate(lines) if "candidate-build-record.json" in l and "printf" in l)
        return "\n".join(lines[start:end + 1])

    def written(self, target):
        snippet = self.record_snippet().replace("${{ matrix.target }}", target)
        with tempfile.TemporaryDirectory() as d:
            env = dict(os.environ, CANDIDATE_SHA=SHA, RUNNER_TEMP=d)
            subprocess.run(["bash", "-euc", snippet], env=env, check=True)
            return json.loads((Path(d) / "candidate-build-record.json").read_text())

    def test_intel_leg_record_has_the_fields_and_passes_candidate_mode(self):
        r = self.written("x86_64-apple-darwin")
        self.assertEqual(r, {"marker": "NOT-A-RELEASE-ASSET", "sha": SHA, **INTEL})
        self.assertEqual(errors(r, candidate=True), [])

    def test_other_legs_keep_the_old_record(self):
        for target in ("aarch64-apple-darwin", "x86_64-unknown-linux-gnu"):
            with self.subTest(target):
                self.assertEqual(self.written(target), {"marker": "NOT-A-RELEASE-ASSET", "sha": SHA})


class ReleaseNotes(unittest.TestCase):
    def test_every_notes_source_has_the_fixed_sentence(self):
        for rel in ("docs/release-notes-template.md", ".github/release-template.md"):
            with self.subTest(rel):
                self.assertIn(SENTENCE, (ROOT / rel).read_text())

    def test_the_published_release_body_has_the_sentence_next_to_the_intel_assets(self):
        doc = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())
        run = next(s["run"] for s in doc["jobs"]["create-release"]["steps"] if s.get("name") == "Create GitHub release")
        body = run[run.index("<<'BODY'"):run.index("\n          BODY") if "\n          BODY" in run else run.index("\nBODY")]
        self.assertIn(SENTENCE, body)
        self.assertLess(body.index("macOS Intel (x86_64)**:"), body.index(SENTENCE))

    def test_release_input_description_asks_for_the_intel_fields(self):
        doc = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())
        desc = doc[True]["workflow_dispatch"]["inputs"]["build_record"]["description"]
        self.assertIn("runtime_tested", desc)
        self.assertIn("headless-smoke-only", desc)


if __name__ == "__main__":
    unittest.main()
