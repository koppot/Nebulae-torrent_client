#!/usr/bin/env python3
"""Kit test: the Windows-only Rust code must type-check and pass clippy
(-D warnings) for the Windows target, run from this machine.

Regression for f1ff870, where macOS gates were green and the Windows build
failed with E0308 (&Arc<VlcLib> passed where Arc<VlcLib> is taken), an
unused import and an unreachable statement, all inside cfg(windows) code that
the macOS compiler never sees. Skipped when the Windows target's std is not
installed (the script exits 3); it never installs anything.

Run: python3 -m pytest scripts/tests/test_windows_target_check.py
"""
import os
import subprocess
import unittest

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SCRIPT = os.path.join(ROOT, "scripts", "check-windows-target.sh")


class WindowsTargetCheck(unittest.TestCase):
    def test_windows_target_typechecks_and_lints(self):
        env = dict(os.environ)
        cargo_bin = os.path.expanduser("~/.rustup/toolchains/stable-aarch64-apple-darwin/bin")
        if os.path.isdir(cargo_bin):
            env["PATH"] = cargo_bin + os.pathsep + env["PATH"]
        r = subprocess.run([SCRIPT], capture_output=True, text=True, env=env, timeout=1800)
        if r.returncode == 3:
            self.skipTest(r.stderr.strip())
        self.assertEqual(r.returncode, 0, (r.stdout + r.stderr)[-4000:])


class ToolchainSelection(unittest.TestCase):
    """The script must use the toolchain rustup selects, not whichever rustc is
    first on PATH. A Homebrew rustc ahead of rustup's has no Windows std, so the
    script wrongly reported the installed target as missing (exit 3)."""

    def _fake(self, tmp, name, body):
        path = os.path.join(tmp, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write("#!/bin/sh\n" + body)
        os.chmod(path, 0o755)
        return path

    def _run(self, with_target, with_rustup=True):
        import tempfile

        scratch = os.environ.get("NEBULAE_TEST_TMP")
        with tempfile.TemporaryDirectory(dir=scratch) as tmp:
            libdir = os.path.join(tmp, "toolchain", "lib")
            if with_target:
                os.makedirs(libdir)
            log = os.path.join(tmp, "cargo.log")
            # Decoy "Homebrew" rustc: its sysroot has no Windows std.
            self._fake(tmp, "decoy/rustc", 'echo "%s/no-such-libdir"\n' % tmp)
            self._fake(tmp, "toolchain/bin/rustc", 'echo "%s"\n' % libdir)
            self._fake(tmp, "toolchain/bin/cargo", 'echo "$@" >> "%s"\n' % log)
            self._fake(tmp, "decoy/cargo", 'echo "$@" >> "%s"\n' % log)
            if with_rustup:
                self._fake(tmp, "decoy/rustup", 'echo "%s/toolchain/bin/rustc"\n' % tmp)
            else:
                self._fake(tmp, "decoy/rustup", "exit 1\n")
            env = dict(os.environ)
            keep = [p for p in env["PATH"].split(os.pathsep) if os.path.isfile(os.path.join(p, "bash"))]
            env["PATH"] = os.pathsep.join([os.path.join(tmp, "decoy")] + keep + ["/usr/bin", "/bin"])
            r = subprocess.run(["bash", SCRIPT], capture_output=True, text=True, env=env, timeout=120)
            calls = open(log, encoding="utf-8").read() if os.path.exists(log) else ""
            return r, calls

    def test_uses_the_rustup_toolchain_ahead_of_a_decoy_rustc_on_path(self):
        r, calls = self._run(with_target=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("check --all-targets --target x86_64-pc-windows-gnu", calls)
        self.assertIn("clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings", calls)

    def test_still_skips_with_exit_3_when_the_selected_toolchain_lacks_the_target(self):
        r, calls = self._run(with_target=False)
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        self.assertIn("SKIPPED", r.stderr)
        self.assertEqual(calls, "")

    def test_when_rustup_cannot_select_a_toolchain_the_rustc_on_path_decides(self):
        r, calls = self._run(with_target=True, with_rustup=False)
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        self.assertEqual(calls, "")


class BuildScriptHostCfg(unittest.TestCase):
    """A build script's #[cfg(target_os)] describes the host, so code gated that
    way is never compiled or linted by a cross-target check (the build.rs
    collapsible_if that only Supermicro saw). Select by CARGO_CFG_TARGET_OS."""

    def test_build_rs_has_no_host_cfg(self):
        path = os.path.join(ROOT, "src-tauri", "build.rs")
        with open(path, encoding="utf-8") as fh:
            lines = [l for l in fh.read().splitlines() if not l.lstrip().startswith("//")]
        bad = [l for l in lines if "cfg(" in l and "target_os" in l or "cfg!(" in l]
        self.assertEqual(bad, [], "host cfg in build.rs; use CARGO_CFG_TARGET_OS: %r" % bad)


if __name__ == "__main__":
    unittest.main()
