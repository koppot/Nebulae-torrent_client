"""Workflow lint: no step may create/edit/upload/delete a GitHub release (or run a
release action) unless scripts/verify-release-provenance.py ran first, in the
same step before the command or in an earlier step of the same job, with a
failing exit that stops the job.

The two private test-build workflows below still attach to the standing DRAFT
release "test-builds" with no provenance gate. That is a recorded owner
decision (see the review notes in Notion), not an oversight: the allowlist is
the only place such a workflow may be named, and a new workflow is never added.

Run: python3 -m pytest scripts/tests/test_workflow_release_provenance.py
"""
import re
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github" / "workflows"

# name -> why it is allowed to publish to the private draft without the gate
UNGATED_DRAFT_TEST_WORKFLOWS = {
    "build-test.yml": "draft release test-builds (private, never published)",
    "build-windows-updater-test.yml": "draft release test-builds (private, never published)",
}

MUTATION_RE = re.compile(r"\bgh\s+release\s+(create|edit|upload|delete)\b")
RELEASE_ACTION_RE = re.compile(
    r"(softprops/action-gh-release|ncipollo/release-action|actions/create-release|"
    r"actions/upload-release-asset|svenstaro/upload-release-action|"
    r"marvinpinto/action-automatic-releases|tauri-apps/tauri-action)"
)
GATE_RE = re.compile(r"verify-release-provenance\.py")
SWALLOW_RE = re.compile(r"\|\||;\s*(true|:)\b|\|\s*(tee|cat|true)\b|&\s*$")


def logical_lines(run):
    """Shell lines with backslash continuations joined; comments dropped."""
    out, cur = [], ""
    for raw in run.splitlines():
        line = raw.rstrip()
        if line.endswith("\\"):
            cur += line[:-1] + " "
            continue
        cur += line
        if not cur.lstrip().startswith("#"):
            out.append(cur)
        cur = ""
    if cur and not cur.lstrip().startswith("#"):
        out.append(cur)
    return out


def gate_line_problems(lines, gate_index, shell):
    probs = []
    line = lines[gate_index]
    for flag in ("--sha", "--require-head"):
        if flag not in line:
            probs.append(f"gate call lacks {flag}")
    if "--record" not in line:
        probs.append("gate call lacks --record/--record-env")
    if SWALLOW_RE.search(line):
        probs.append("gate call's exit status is swallowed (|| / pipe / &)")
    if shell in ("pwsh", "powershell"):
        nxt = " ".join(lines[gate_index + 1 : gate_index + 3])
        if "$LASTEXITCODE" not in nxt or not re.search(r"\b(throw|exit)\b", nxt):
            probs.append("PowerShell gate call is not followed by a $LASTEXITCODE check that throws")
    return probs


def lint_workflow(doc, name):
    errs = []
    for jname, job in (doc.get("jobs") or {}).items():
        steps = job.get("steps") or []
        job_shell = (job.get("defaults") or {}).get("run", {}).get("shell")
        for idx, step in enumerate(steps):
            run = step.get("run") or ""
            uses = step.get("uses") or ""
            label = f"{name}:{jname}:{step.get('name', idx)}"
            lines = logical_lines(run)
            muts = [i for i, ln in enumerate(lines) if MUTATION_RE.search(ln)]
            is_action = bool(RELEASE_ACTION_RE.search(uses))
            if not muts and not is_action:
                continue
            for i in muts:
                # "gh release create ... || gh release edit ..." is the create-or-edit idiom
                if SWALLOW_RE.search(lines[i]) and "gh release create" not in lines[i]:
                    errs.append(f"{label}: release command's failure is swallowed: {lines[i].strip()[:90]}")
            if step.get("continue-on-error") is True or job.get("continue-on-error") is True:
                errs.append(f"{label}: release mutation runs under continue-on-error")
            shell = step.get("shell") or job_shell or "bash"
            first_mut = muts[0] if muts else len(lines)
            inline = [i for i, ln in enumerate(lines) if GATE_RE.search(ln) and i < first_mut]
            if inline:
                for g in inline:
                    for pr in gate_line_problems(lines, g, shell):
                        errs.append(f"{label}: {pr}")
                continue
            ok = False
            for prev in steps[:idx]:
                pl = logical_lines(prev.get("run") or "")
                gi = [i for i, ln in enumerate(pl) if GATE_RE.search(ln)]
                if not gi:
                    continue
                pshell = prev.get("shell") or job_shell or "bash"
                probs = [p for g in gi for p in gate_line_problems(pl, g, pshell)]
                if prev.get("continue-on-error") is True:
                    probs.append("gate step has continue-on-error")
                if prev.get("if") not in (None, step.get("if")):
                    probs.append("gate step has its own if: condition")
                if not probs:
                    ok = True
                    break
            if not ok:
                errs.append(f"{label}: release mutation without a valid provenance gate before it")
    return errs


def load(path):
    return yaml.safe_load(Path(path).read_text(encoding="utf-8"))


def doc_of(text):
    return yaml.safe_load(text)


class WorkflowsAreGated(unittest.TestCase):
    def test_every_workflow_release_mutation_is_gated(self):
        for wf in sorted(WORKFLOWS.glob("*.yml")):
            if wf.name in UNGATED_DRAFT_TEST_WORKFLOWS:
                continue
            self.assertEqual(lint_workflow(load(wf), wf.name), [], wf.name)

    def test_the_allowlist_names_real_workflows_that_do_publish_to_the_draft(self):
        # An allowlist entry that no longer mutates a release is stale and must be removed.
        for name in UNGATED_DRAFT_TEST_WORKFLOWS:
            text = (WORKFLOWS / name).read_text(encoding="utf-8")
            self.assertTrue(MUTATION_RE.search(text), f"{name} no longer mutates a release: drop it from the allowlist")
            self.assertIn("test-builds", text)

    def test_release_yml_is_covered_and_not_vacuous(self):
        doc = load(WORKFLOWS / "release.yml")
        mutating = 0
        for job in doc["jobs"].values():
            for step in job.get("steps") or []:
                mutating += len(MUTATION_RE.findall(step.get("run") or ""))
        self.assertGreaterEqual(mutating, 7, "release.yml publish steps changed; re-check the gate placement")
        self.assertEqual(lint_workflow(doc, "release.yml"), [])

    def test_release_yml_requires_the_approved_sha_and_record_inputs(self):
        doc = load(WORKFLOWS / "release.yml")
        inputs = doc[True]["workflow_dispatch"]["inputs"]  # PyYAML reads the key "on" as True
        for key in ("approved_sha", "build_record"):
            self.assertTrue(inputs[key]["required"], key)
        self.assertEqual(doc["env"]["APPROVED_SHA"], "${{ github.event.inputs.approved_sha }}")
        self.assertEqual(doc["env"]["BUILD_RECORD_JSON"], "${{ github.event.inputs.build_record }}")

    def test_release_yml_has_no_swallowed_upload(self):
        text = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")
        for line in text.splitlines():
            if "gh release upload" in line:
                self.assertNotIn("|| true", line, line)

    def test_release_yml_record_is_never_interpolated_into_shell_text(self):
        text = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")
        run_lines = [ln for ln in text.splitlines() if "verify-release-provenance.py" in ln and "python" in ln]
        self.assertGreaterEqual(len(run_lines), 5)
        for ln in run_lines:
            self.assertNotIn("github.event.inputs", ln, ln)

    def test_create_release_job_gates_the_record_and_head_before_creating(self):
        doc = load(WORKFLOWS / "release.yml")
        steps = doc["jobs"]["create-release"]["steps"]
        runs = [s.get("run") or "" for s in steps]
        gate = next(i for i, r in enumerate(runs) if GATE_RE.search(r))
        create = next(i for i, r in enumerate(runs) if "gh release create" in r)
        self.assertLess(gate, create)
        self.assertIn("--record-only", runs[gate])
        self.assertIn("--require-head", runs[gate])
        self.assertTrue(any("actions/checkout" in (s.get("uses") or "") for s in steps[:gate]))

    def test_aggregate_job_gates_before_sha256sums_and_latest_json(self):
        doc = load(WORKFLOWS / "release.yml")
        steps = doc["jobs"]["aggregate-release"]["steps"]
        runs = [s.get("run") or "" for s in steps]
        gate = next(i for i, r in enumerate(runs) if GATE_RE.search(r))
        sums = next(i for i, r in enumerate(runs) if "SHA256SUMS.txt --clobber" in r)
        latest = next(i for i, r in enumerate(runs) if "latest.json --clobber" in r)
        self.assertLess(gate, sums)
        self.assertLess(sums, latest)


class LintHasTeeth(unittest.TestCase):
    GATE = 'python3 scripts/verify-release-provenance.py --sha "$A" --record-env R --require-head f'

    def lint(self, body):
        indented = "\n".join("          " + ln for ln in body.splitlines())
        text = "jobs:\n  j:\n    steps:\n      - name: up\n        run: |\n" + indented + "\n"
        return lint_workflow(doc_of(text), "x.yml")

    def test_upload_without_gate_fails(self):
        self.assertTrue(self.lint('gh release upload "$T" f'))

    def test_upload_after_inline_gate_passes(self):
        self.assertEqual(self.lint(self.GATE + '\ngh release upload "$T" f'), [])

    def test_gate_after_upload_fails(self):
        self.assertTrue(self.lint('gh release upload "$T" f\n' + self.GATE))

    def test_swallowed_gate_or_upload_fails(self):
        self.assertTrue(self.lint(self.GATE + ' || true\ngh release upload "$T" f'))
        self.assertTrue(self.lint(self.GATE + '\ngh release upload "$T" f || true'))
        self.assertTrue(self.lint(self.GATE + ' | tee gate.log\ngh release upload "$T" f'))

    def test_gate_without_required_flags_fails(self):
        self.assertTrue(self.lint('python3 scripts/verify-release-provenance.py --sha "$A" f\ngh release upload "$T" f'))
        self.assertTrue(self.lint('python3 scripts/verify-release-provenance.py --record-env R --require-head f\ngh release upload "$T" f'))

    def test_commented_gate_does_not_count(self):
        self.assertTrue(self.lint('# ' + self.GATE + '\ngh release upload "$T" f'))

    def test_multiline_gate_with_continuations_counts(self):
        gate = 'python3 scripts/verify-release-provenance.py \\\n  --sha "$A" \\\n  --record-env R --require-head f'
        self.assertEqual(self.lint(gate + '\ngh release upload "$T" f'), [])

    def test_earlier_gate_step_counts_only_if_it_cannot_be_skipped_or_ignored(self):
        text = """
jobs:
  j:
    steps:
      - name: gate
        %s
        run: python3 scripts/verify-release-provenance.py --sha $A --record-env R --require-head f
      - name: up
        run: gh release upload "$T" f
"""
        self.assertEqual(lint_workflow(doc_of(text % ""), "x.yml"), [])
        for extra in ("continue-on-error: true", "if: runner.os == 'Linux'"):
            self.assertTrue(lint_workflow(doc_of(text % extra), "x.yml"), extra)

    def test_gate_in_a_different_job_does_not_count(self):
        text = """
jobs:
  gate:
    steps:
      - run: python3 scripts/verify-release-provenance.py --sha $A --record-env R --require-head f
  up:
    needs: gate
    steps:
      - run: gh release upload "$T" f
"""
        self.assertTrue(lint_workflow(doc_of(text), "x.yml"))

    def test_powershell_gate_needs_an_exit_code_check(self):
        text = """
jobs:
  j:
    steps:
      - shell: pwsh
        run: |
          python scripts/verify-release-provenance.py --sha $env:A --record-env R --require-head f
          %s
          gh release upload $tag f
"""
        self.assertTrue(lint_workflow(doc_of(text % "Write-Host hi"), "x.yml"))
        self.assertEqual(lint_workflow(doc_of(text % 'if ($LASTEXITCODE -ne 0) { throw "no" }'), "x.yml"), [])

    def test_release_action_is_a_mutation(self):
        text = """
jobs:
  j:
    steps:
      - uses: softprops/action-gh-release@v2
"""
        self.assertTrue(lint_workflow(doc_of(text), "x.yml"))

    def test_continue_on_error_on_the_upload_fails(self):
        text = """
jobs:
  j:
    steps:
      - run: |
          python3 scripts/verify-release-provenance.py --sha $A --record-env R --require-head f
          gh release upload "$T" f
        continue-on-error: true
"""
        self.assertTrue(lint_workflow(doc_of(text), "x.yml"))


if __name__ == "__main__":
    unittest.main()
