"""Round 5 item 14: every build entry prints "git status --porcelain" before copying
inputs, after copying them and after the build, and refuses when it is not empty.

Behaviour tests run the helper scripts against throwaway git repositories (no
commit is made, so no identity is involved); structural tests pin the order of the
three checkpoints in the entry scripts.

Run: python3 -m pytest scripts/tests/test_clean_tree_checkpoints.py
"""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SH_HELPER = REPO / "scripts" / "assert-clean-tree.sh"
PS_HELPER = REPO / "scripts" / "windows" / "assert-clean-tree.ps1"
PWSH = shutil.which("pwsh") or ("/opt/homebrew/bin/pwsh" if Path("/opt/homebrew/bin/pwsh").is_file() else None)


def git_init(path):
    subprocess.run(["git", "init", "-q", str(path)], check=True)
    (Path(path) / ".git" / "info" / "exclude").write_text("ignored.bin\n")


def run_sh(cwd, label="lbl"):
    return subprocess.run(["sh", str(SH_HELPER), label], cwd=cwd, capture_output=True, text=True)


class ShellHelper(unittest.TestCase):
    def test_clean_tree_prints_the_status_header_and_passes(self):
        with tempfile.TemporaryDirectory() as d:
            git_init(d)
            r = run_sh(d, "before copying inputs")
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn("git status --porcelain [before copying inputs]:", r.stdout)
            self.assertIn("(empty)", r.stdout)

    def test_untracked_file_is_printed_and_refused(self):
        with tempfile.TemporaryDirectory() as d:
            git_init(d)
            (Path(d) / "stray.txt").write_text("x")
            r = run_sh(d, "after build")
            self.assertEqual(r.returncode, 1)
            self.assertIn("?? stray.txt", r.stdout)
            self.assertIn("after build", r.stderr)

    def test_staged_file_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            git_init(d)
            (Path(d) / "a.txt").write_text("x")
            subprocess.run(["git", "add", "a.txt"], cwd=d, check=True)
            r = run_sh(d)
            self.assertEqual(r.returncode, 1)
            self.assertIn("A  a.txt", r.stdout)

    def test_an_ignored_file_does_not_count(self):
        with tempfile.TemporaryDirectory() as d:
            git_init(d)
            (Path(d) / "ignored.bin").write_text("x")
            self.assertEqual(run_sh(d).returncode, 0)

    def test_not_a_git_repository_is_a_refusal(self):
        with tempfile.TemporaryDirectory() as d:
            env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(Path(d).parent))
            r = subprocess.run(["sh", str(SH_HELPER), "x"], cwd=d, capture_output=True, text=True, env=env)
            self.assertEqual(r.returncode, 1)
            self.assertIn("git failed to run", r.stderr)


@unittest.skipUnless(PWSH, "pwsh not available")
class PowerShellHelper(unittest.TestCase):
    def run_ps(self, cwd, label="lbl"):
        return subprocess.run([PWSH, "-NoProfile", "-File", str(PS_HELPER), "-Label", label],
                              cwd=cwd, capture_output=True, text=True)

    def test_clean_then_dirty(self):
        with tempfile.TemporaryDirectory() as d:
            git_init(d)
            ok = self.run_ps(d, "before copying inputs")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertIn("git status --porcelain [before copying inputs]:", ok.stdout)
            self.assertIn("(empty)", ok.stdout)
            (Path(d) / "stray.txt").write_text("x")
            bad = self.run_ps(d, "after build")
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("?? stray.txt", bad.stdout)

    def test_not_a_git_repository_is_a_refusal(self):
        with tempfile.TemporaryDirectory() as d:
            env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(Path(d).parent))
            r = subprocess.run([PWSH, "-NoProfile", "-File", str(PS_HELPER), "-Label", "x"],
                               cwd=d, capture_output=True, text=True, env=env)
            self.assertNotEqual(r.returncode, 0)

    def test_the_changed_powershell_files_parse(self):
        for rel in ("scripts/windows/assert-clean-tree.ps1", "scripts/windows/build-windows.ps1",
                    "scripts/windows/verify-clean-build.ps1", "scripts/windows/verify-package.ps1"):
            script = ("$t=$null;$e=$null;[void][System.Management.Automation.Language.Parser]::ParseFile("
                      f"'{REPO / rel}',[ref]$t,[ref]$e);'ERRORS='+$e.Count")
            r = subprocess.run([PWSH, "-NoProfile", "-Command", script], capture_output=True, text=True)
            self.assertIn("ERRORS=0", r.stdout, rel + r.stdout + r.stderr)


def code_lines(path):
    return [ln for ln in Path(path).read_text().splitlines() if not ln.lstrip().startswith("#")]


def index_of(lines, needle, start=0):
    for i in range(start, len(lines)):
        if needle in lines[i]:
            return i
    raise AssertionError(f"{needle!r} not found after line {start}")


def last_index_of(lines, pattern):
    hits = [i for i, ln in enumerate(lines) if re.search(pattern, ln)]
    assert hits, pattern
    return hits[-1]


class EntryScriptCheckpoints(unittest.TestCase):
    def check_order(self, name, first_copy, last_copy, build):
        lines = code_lines(REPO / "scripts" / name)
        c1 = index_of(lines, 'assert-clean-tree.sh "before copying inputs"')
        c2 = index_of(lines, 'assert-clean-tree.sh "after copying inputs"')
        c3 = index_of(lines, 'assert-clean-tree.sh "after build"')
        copy_first = index_of(lines, first_copy)
        copy_last = last_index_of(lines, last_copy)
        build_at = index_of(lines, build)
        provenance = index_of(lines, "strings -a")
        self.assertLess(c1, copy_first, f"{name}: checkpoint 1 must precede the first input copy")
        self.assertLess(copy_last, c2, f"{name}: checkpoint 2 must follow the last input copy")
        self.assertLess(c2, build_at, f"{name}: checkpoint 2 must precede the build")
        self.assertLess(build_at, c3, f"{name}: checkpoint 3 must follow the build")
        self.assertLess(c3, provenance, f"{name}: checkpoint 3 must precede the build ID read")
        for i in (c1, c2, c3):
            self.assertIn("|| {", lines[i], f"{name}: a failing checkpoint must stop the script")
            self.assertIn("exit 1", lines[i])
        return lines

    def test_macos_entry_orders_the_three_checkpoints(self):
        lines = self.check_order("build-entry-macos.sh", "fetch-geo-assets.sh", r"\./scripts/bundle-(tailscale|jre)", "pnpm tauri build")
        rehearsal = index_of(lines, "NEBULAE_STAGING_ONLY")
        self.assertLess(index_of(lines, 'assert-clean-tree.sh "after copying inputs"'), rehearsal,
                        "the staging-only rehearsal must also pass checkpoint 2")

    def test_linux_entry_orders_the_three_checkpoints(self):
        self.check_order("build-entry-linux.sh", "fetch-geo-assets.sh", r"\./scripts/bundle-linux", "pnpm tauri build")

    def test_no_entry_script_checks_the_tree_without_printing_it(self):
        for name in ("build-entry-macos.sh", "build-entry-linux.sh"):
            for ln in code_lines(REPO / "scripts" / name):
                self.assertNotIn('$(git status --porcelain)', ln, f"{name}: {ln.strip()}")

    def test_helper_is_executable_in_the_checkout(self):
        self.assertTrue(os.access(SH_HELPER, os.X_OK))


class WindowsCheckpoints(unittest.TestCase):
    def test_build_windows_checks_before_any_input_and_exempts_nothing(self):
        lines = code_lines(REPO / "scripts" / "windows" / "build-windows.ps1")
        text = "\n".join(lines)
        self.assertNotIn("allowedUntracked", text)
        self.assertNotIn("$blocking", text)
        c1 = index_of(lines, 'assert-clean-tree.ps1") -Label "before copying inputs"')
        self.assertLess(c1, index_of(lines, "fetch-geo-assets.ps1"))
        self.assertLess(c1, index_of(lines, "$frozen = @("))

    def test_verify_clean_build_prints_status_after_the_build(self):
        s = (REPO / "scripts" / "windows" / "verify-clean-build.ps1").read_text()
        self.assertIn('assert-clean-tree.ps1") -Label "after build"', s)
        self.assertLess(s.index("clean provenance OK"), s.index("assert-clean-tree.ps1"))

    def test_recipe_runs_checkpoint_two_between_the_copy_and_the_build(self):
        s = (REPO / "scripts" / "windows" / "BUILD_RECIPE.md").read_text()
        robocopy = s.index("robocopy ")
        cp2 = s.index('assert-clean-tree.ps1 -Label "after copying inputs"')
        build = s.index("pnpm tauri build")
        self.assertLess(robocopy, cp2)
        self.assertLess(cp2, build)
        self.assertIn('assert-clean-tree.ps1 -Label "after build"', s)


class BuildRsBuildId(unittest.TestCase):
    """src-tauri/build.rs must stamp "<HEAD>-dirty" when "git status --porcelain"
    prints anything, untracked files included. The real source text is compiled:
    git_output() and the revision/worktree_state block are cut out of build.rs."""

    @classmethod
    def setUpClass(cls):
        rustc = shutil.which("rustc")
        if rustc is None:
            raise unittest.SkipTest("rustc not on PATH")
        src = (REPO / "src-tauri" / "build.rs").read_text()
        fn = re.search(r"fn git_output\(.*?\n\}\n", src, re.S)
        block = re.search(r"    let revision = git_output.*?NEBULAE_BUILD_ID=[^\n]*\n", src, re.S)
        assert fn and block, "build.rs layout changed; update this extraction"
        cls.tmp = tempfile.mkdtemp()
        harness = Path(cls.tmp) / "harness.rs"
        harness.write_text(
            "use std::path::Path;\nuse std::process::Command;\n"
            + fn.group(0)
            + "fn main() {\n"
            + "    let arg = std::env::args().nth(1).unwrap();\n"
            + "    let repo_dir: &Path = Path::new(&arg);\n"
            + block.group(0)
            + "}\n"
        )
        cls.exe = Path(cls.tmp) / "harness"
        subprocess.run([rustc, "--edition", "2021", str(harness), "-o", str(cls.exe)],
                       check=True, capture_output=True)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def build_id(self, repo):
        out = subprocess.run([str(self.exe), str(repo)], capture_output=True, text=True, check=True).stdout
        m = re.search(r"cargo:rustc-env=NEBULAE_BUILD_ID=(\S+)", out)
        self.assertIsNotNone(m, out)
        return m.group(1)

    def clone_of_head(self, parent):
        dest = Path(parent) / "clone"
        subprocess.run(["git", "clone", "-q", str(REPO), str(dest)], check=True, capture_output=True)
        head = subprocess.run(["git", "-C", str(dest), "rev-parse", "HEAD"],
                              check=True, capture_output=True, text=True).stdout.strip()
        return dest, head

    def test_clean_checkout_is_stamped_with_its_commit_and_clean(self):
        with tempfile.TemporaryDirectory() as d:
            dest, head = self.clone_of_head(d)
            self.assertEqual(self.build_id(dest), head + "-clean")

    def test_an_untracked_file_makes_it_dirty(self):
        with tempfile.TemporaryDirectory() as d:
            dest, head = self.clone_of_head(d)
            (dest / "stray.txt").write_text("x")
            self.assertEqual(self.build_id(dest), head + "-dirty")

    def test_a_modified_tracked_file_makes_it_dirty(self):
        with tempfile.TemporaryDirectory() as d:
            dest, head = self.clone_of_head(d)
            with open(dest / "README.md", "a") as f:
                f.write("\nx\n")
            self.assertEqual(self.build_id(dest), head + "-dirty")

    def test_a_gitignored_file_does_not_make_it_dirty(self):
        with tempfile.TemporaryDirectory() as d:
            dest, head = self.clone_of_head(d)
            (dest / ".git" / "info" / "exclude").write_text("ignored.bin\n")
            (dest / "ignored.bin").write_text("x")
            self.assertEqual(self.build_id(dest), head + "-clean")

    def test_a_directory_that_is_not_a_repository_is_unknown_not_clean(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(self.build_id(d), "unknown-unknown")


if __name__ == "__main__":
    unittest.main()
