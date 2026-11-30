"""Candidate mode: a NOT-A-RELEASE-ASSET build record is refused in release mode and
accepted only by the explicit --candidate mode, which says it is not a release gate."""
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "verify-release-provenance.py"
spec = importlib.util.spec_from_file_location("vrp", SCRIPT)
vrp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vrp)

SHA = "a" * 40
MARKED = {"marker": "NOT-A-RELEASE-ASSET", "sha": SHA}
RELEASE_GOOD = {"sha": SHA, "fresh_clone": True, "git_status_before": "", "git_status_after": "",
                "gates": {"baseline_comparison": "passed", "package_manifest": "passed"},
                "unverified_items": []}


class CandidateRecord(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.binary = self.dir / "nebulae"
        self.binary.write_bytes(b"\0" * 8 + (SHA + "-clean").encode() + b"\0" * 8)

    def cli(self, record, *flags):
        rec = self.dir / "record.json"
        rec.write_text(json.dumps(record), encoding="utf-8")
        return subprocess.run([sys.executable, str(SCRIPT), *flags, "--sha", SHA, "--record", str(rec),
                               str(self.binary)], capture_output=True, text=True, timeout=60)

    def test_release_mode_refuses_a_marked_record_even_if_it_is_otherwise_complete(self):
        for rec in (dict(RELEASE_GOOD, marker="NOT-A-RELEASE-ASSET"), dict(RELEASE_GOOD, candidate=True), MARKED):
            errs = vrp.verify(SHA, [str(self.binary)], rec)
            self.assertTrue(any("NOT-A-RELEASE-ASSET" in e and "refuses" in e for e in errs), (rec, errs))

    def test_release_mode_still_accepts_an_unmarked_complete_record(self):
        self.assertEqual(vrp.verify(SHA, [str(self.binary)], RELEASE_GOOD), [])

    def test_candidate_mode_accepts_a_marked_record_with_a_clean_embedded_id(self):
        self.assertEqual(vrp.verify(SHA, [str(self.binary)], MARKED, candidate=True), [])

    def test_candidate_mode_refuses_an_unmarked_record(self):
        errs = vrp.verify(SHA, [str(self.binary)], RELEASE_GOOD, candidate=True)
        self.assertTrue(any("requires the NOT-A-RELEASE-ASSET marker" in e for e in errs), errs)
        errs = vrp.verify(SHA, [str(self.binary)], dict(MARKED, marker="other"), candidate=True)
        self.assertTrue(errs)

    def test_candidate_mode_still_checks_the_sha_and_the_embedded_id(self):
        self.assertTrue(vrp.verify(SHA, [str(self.binary)], dict(MARKED, sha="b" * 40), candidate=True))
        self.binary.write_bytes((SHA + "-dirty").encode())
        self.assertTrue(vrp.verify(SHA, [str(self.binary)], MARKED, candidate=True))

    def test_cli_states_that_a_candidate_check_is_not_a_release_gate(self):
        ok = self.cli(MARKED, "--candidate")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn("PROVENANCE CANDIDATE CHECK OK (NOT-A-RELEASE-ASSET: not a release gate)", ok.stdout)
        self.assertNotIn("PROVENANCE OK", ok.stdout)

    def test_cli_release_mode_exits_nonzero_on_a_marked_record(self):
        r = self.cli(MARKED)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("PROVENANCE FAILED", r.stdout)

    def test_the_manifest_generator_refuses_a_candidate_record(self):
        rec = self.dir / "r.json"
        rec.write_text(json.dumps(MARKED), encoding="utf-8")
        r = subprocess.run([sys.executable, str(ROOT / "scripts" / "generate-updater-manifest.py"),
                            "--sha", SHA, "--record", str(rec), str(self.binary)],
                           capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("release mode refuses it", r.stderr)


class CandidateGateWiring(unittest.TestCase):
    SH = (ROOT / "scripts" / "verify-delivered-package.sh").read_text(encoding="utf-8")

    def run_sh(self, *args):
        return subprocess.run(["bash", str(ROOT / "scripts" / "verify-delivered-package.sh"), *args],
                              capture_output=True, text=True, timeout=30)

    def test_the_flag_is_parsed_before_the_positionals_and_release_stays_four_required_args(self):
        self.assertIn('if [[ "${1:-}" == "--candidate" ]]', self.SH)
        self.assertLess(self.SH.index('"--candidate"'), self.SH.index('DMG_PATH="${1:?usage'))
        for args in (("--candidate",), ("--candidate", "a.dmg", "b.tgz", "c" * 40)):
            r = self.run_sh(*args)
            self.assertNotEqual(r.returncode, 0, args)
            self.assertIn("usage:", r.stderr + r.stdout, args)

    def test_candidate_mode_skips_only_the_production_key_signature_step_and_says_so(self):
        sig = self.SH.index("cargo run --quiet --features=")
        skip = self.SH.index('if [[ "$CANDIDATE" -eq 1 ]]; then\n    printf "\u26a0\ufe0f  CANDIDATE CHECK')
        self.assertLess(skip, sig)
        self.assertIn("elif [[ -f \"$UPDATER_PATH\" ]]; then", self.SH)
        self.assertIn("CANDIDATE CHECK (NOT-A-RELEASE-ASSET)", self.SH)
        self.assertIn("CANDIDATE CHECKS PASSED (NOT-A-RELEASE-ASSET: this is not a release gate)", self.SH)

    def test_candidate_mode_uses_the_provenance_candidate_flag_and_release_mode_does_not(self):
        cand = self.SH.index("PROV_ARGS=(--candidate)")
        rel = self.SH.index('verify-release-provenance.py" --sha "$APPROVED_SHA"')
        self.assertLess(cand, rel)
        self.assertNotIn("--candidate", self.SH[rel:self.SH.index("pass \"Release provenance gate passed")])

    def test_release_mode_still_requires_the_updater_tarball_and_signature(self):
        self.assertIn('[[ -f "$UPDATER_PATH" ]] || fail "Updater payload not found at $UPDATER_PATH"', self.SH)
        self.assertIn('[[ -f "$UPDATER_SIG_PATH" ]] || fail "Missing detached signature', self.SH)


class CandidateWorkflowsUseCandidateMode(unittest.TestCase):
    def test_both_candidate_workflows_run_the_candidate_mode_with_a_marked_record(self):
        for name in ("candidate-build.yml", "windows-candidate.yml"):
            body = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")
            self.assertIn("scripts/verify-release-provenance.py --candidate --sha", body, name)
            self.assertIn('"marker":"NOT-A-RELEASE-ASSET"', body, name)


if __name__ == "__main__":
    unittest.main()
