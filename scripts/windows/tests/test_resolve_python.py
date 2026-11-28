"""resolve-python.ps1 must skip the Microsoft Store python stub (exists, exits
9009) and return a working Python 3; the verify scripts use it instead of a
bare Get-Command python. Runs under pwsh when available.
"""
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
PS1 = REPO / "scripts" / "windows" / "resolve-python.ps1"
PWSH = "/opt/homebrew/bin/pwsh"


def stub(path, body):
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text("#!/bin/sh\n" + body)
    os.chmod(path, os.stat(path).st_mode | stat.S_IXUSR)


@unittest.skipUnless(Path(PWSH).is_file() and sys.platform != "win32", "needs pwsh on a POSIX host")
class ResolvePython(unittest.TestCase):
    def run_ps(self, dirs):
        env = dict(os.environ, PATH=os.pathsep.join(dirs))
        script = f". '{PS1}'; $p = Resolve-Python; if ($p) {{ Write-Output $p }} else {{ Write-Output NONE }}"
        r = subprocess.run([PWSH, "-NoProfile", "-Command", script], capture_output=True, text=True, env=env)
        return r.stdout.strip()

    def test_store_stub_is_skipped_for_a_working_python(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = os.path.join(tmp, "Microsoft", "WindowsApps")
            good = os.path.join(tmp, "good")
            stub(os.path.join(store, "python"), "echo 'Python was not found' >&2\nexit 9009\n")
            stub(os.path.join(good, "python"), "echo 'Python 3.12.1'\n")
            self.assertEqual(self.run_ps([store, good]), os.path.join(good, "python"))

    def test_broken_python_is_skipped_and_none_when_nothing_works(self):
        with tempfile.TemporaryDirectory() as tmp:
            bad = os.path.join(tmp, "bad")
            stub(os.path.join(bad, "python"), "echo 'Python was not found' >&2\nexit 9009\n")
            self.assertEqual(self.run_ps([bad]), "NONE")


@unittest.skipUnless(Path(PWSH).is_file() and sys.platform != "win32", "needs pwsh on a POSIX host")
class VersionQuery(unittest.TestCase):
    def test_hostile_installer_path_reaches_get_item_intact(self):
        # The command text verify_installer.py runs; the path travels in the environment.
        src = (REPO / "scripts" / "windows" / "verify_installer.py").read_text()
        self.assertIn("Get-Item -LiteralPath $env:NEBULAE_VERIFY_INSTALLER", src)
        with tempfile.TemporaryDirectory() as tmp:
            hostile = os.path.join(tmp, "a'b [1] $x ``t.exe")
            Path(hostile).write_bytes(b"x")
            r = subprocess.run(
                [PWSH, "-NoProfile", "-Command",
                 "(Get-Item -LiteralPath $env:NEBULAE_VERIFY_INSTALLER).Name"],
                capture_output=True, text=True,
                env={**os.environ, "NEBULAE_VERIFY_INSTALLER": hostile})
            self.assertEqual(r.stdout.strip(), os.path.basename(hostile), r.stderr)


if __name__ == "__main__":
    unittest.main()
