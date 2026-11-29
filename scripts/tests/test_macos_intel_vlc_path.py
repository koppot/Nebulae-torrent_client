#!/usr/bin/env python3
"""The Intel (x86_64) macOS VLC path builds the patched runtime or fails; it never bundles the unmodified official VLC.

Run: python3 -m pytest scripts/tests/test_macos_intel_vlc_path.py
"""
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BUNDLE = ROOT / "scripts" / "bundle-macos-vlc.sh"
STAGE = ROOT / "scripts" / "stage-vlc-runtime.sh"
MARKERS = ROOT / "scripts" / "macos" / "check-vlc-patch-markers.sh"

NAV = ["libvlc_media_player_navigate_menu", "libvlc_media_player_get_bluray_playlist_id",
       "libvlc_media_player_get_bluray_menu_open"]
VT = "VTDecompressionSessionCanAcceptFormatDescription"


def branch(text, label, nxt):
    i = text.index(label)
    return text[i:text.index(nxt, i)]


class BundleScriptShape(unittest.TestCase):
    """Static pins; they hold on every host."""

    def setUp(self):
        self.text = BUNDLE.read_text()
        self.x64 = branch(self.text, "    x86_64-apple-darwin)\n        export", "        ;;\nesac")

    def test_x86_64_branch_never_copies_the_official_runtime(self):
        self.assertNotIn("cp -R", self.x64)
        self.assertNotIn("OFFICIAL_APP/Contents", self.x64)
        self.assertNotIn("|| true", self.x64)
        self.assertNotIn("cp -R \"$OFFICIAL_APP", self.text)
        self.assertNotIn("::warning title=macOS x86_64 VLC runtime is unpatched", self.text)

    def test_x86_64_branch_builds_stages_and_checks_markers(self):
        self.assertIn("NEBULAE_TARGET_ARCH=x86_64", self.x64)
        self.assertLess(self.x64.index("build-vlc-runtime.sh"), self.x64.index("stage-vlc-runtime.sh"))
        self.assertLess(self.x64.index("stage-vlc-runtime.sh"), self.x64.index("check-vlc-patch-markers.sh"))
        self.assertIn("src-tauri/resources/vlc\" x86_64", self.x64.replace("$REPO_ROOT/", ""))

    def test_host_check_precedes_any_download(self):
        self.assertLess(self.text.index('"$(uname -m)" != "x86_64"'), self.text.index("curl -fL"))

    def test_arm64_branch_is_unchanged(self):
        arm = branch(self.text, "    aarch64-apple-darwin)\n        NEBULAE", "        ;;")
        self.assertEqual(arm, '    aarch64-apple-darwin)\n        NEBULAE_TARGET_ARCH=arm64 "$SCRIPT_DIR/build-vlc-runtime.sh"\n'
                              '        VLC_OFFICIAL_APP="$OFFICIAL_APP" "$SCRIPT_DIR/stage-vlc-runtime.sh"\n')

    def test_stage_verifies_with_the_arch_it_staged(self):
        body = STAGE.read_text()
        self.assertIn('NEBULAE_TARGET_ARCH="$TARGET_ARCH" "$SCRIPT_DIR/verify-vlc-runtime.sh"', body)


@unittest.skipIf(platform.machine() == "x86_64", "needs a non-Intel host to prove the refusal")
@unittest.skipUnless(sys.platform == "darwin", "macOS only")
class NonIntelHostRefuses(unittest.TestCase):
    def test_x86_64_target_on_an_arm64_host_fails_before_downloading(self):
        with tempfile.TemporaryDirectory(prefix="nebulae_intel_vlc_") as d:
            # A curl that always fails keeps a regression (the old script ran here) offline and
            # confined to this directory: the old script would stop at the download, not at the host check.
            stub = Path(d) / "bin"
            stub.mkdir()
            (stub / "curl").write_text("#!/bin/sh\nexit 22\n")
            (stub / "curl").chmod(0o755)
            env = dict(os.environ, NEBULAE_VLC_WORK=str(Path(d) / "work"), NEBULAE_VLC_DEST=str(Path(d) / "vlc"),
                       PATH=f"{stub}:{os.environ['PATH']}")
            r = subprocess.run(["bash", str(BUNDLE), "x86_64-apple-darwin"], capture_output=True, text=True, env=env, timeout=60)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("native x86_64 Mac", r.stderr)
            self.assertIn("never bundled", r.stderr)
            self.assertFalse((Path(d) / "work").exists(), "nothing may be downloaded")
            self.assertFalse((Path(d) / "vlc").exists(), "nothing may be staged")


@unittest.skipUnless(sys.platform == "darwin" and shutil.which("clang") and shutil.which("lipo") and shutil.which("dyld_info"),
                     "builds real Mach-O fixtures")
class PatchMarkerCheck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="nebulae_markers_"))

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def dylib(self, path, source, arch):
        path.parent.mkdir(parents=True, exist_ok=True)
        c = path.with_suffix(".c")
        c.write_text(source)
        r = subprocess.run(["clang", "-arch", arch, "-dynamiclib", "-o", str(path), str(c)], capture_output=True, text=True)
        if r.returncode != 0:
            raise unittest.SkipTest(f"cannot build {arch} fixture: {r.stderr[:200]}")
        c.unlink()

    def runtime(self, name, arch="x86_64", nav=NAV, vt=True, strings=("bluray-playlist-id", "bluray-menu-open")):
        root = self.tmp / name / "vlc"
        self.dylib(root / "lib" / "libvlc.5.dylib", "".join(f"int {n}(void){{return 1;}}\n" for n in nav) or "int other(void){return 0;}\n", arch)
        self.dylib(root / "plugins" / "libvideotoolbox_plugin.dylib",
                   f"int {VT}(void){{return 1;}}\n" if vt else "int other(void){return 0;}\n", arch)
        body = "".join(f'const char *s{i} = "{s}";\n' for i, s in enumerate(strings)) or "int other(void){return 0;}\n"
        self.dylib(root / "plugins" / "liblibbluray_plugin.dylib", body, arch)
        return root

    def check(self, root, arch="x86_64"):
        return subprocess.run(["bash", str(MARKERS), str(root), arch], capture_output=True, text=True, timeout=120)

    def test_patched_x86_64_runtime_passes(self):
        r = self.check(self.runtime("good"))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("patched Nebulae VLC runtime for x86_64", r.stdout)

    def test_unmodified_runtime_without_any_marker_fails(self):
        r = self.check(self.runtime("stock", nav=[], vt=False, strings=()))
        self.assertEqual(r.returncode, 1)
        self.assertIn("not the patched runtime", r.stderr)

    def test_each_missing_marker_fails_and_is_named(self):
        cases = {
            "navigate": (dict(nav=NAV[1:]), "navigate_menu"),
            "playlist-export": (dict(nav=[NAV[0], NAV[2]]), "get_bluray_playlist_id"),
            "menu-export": (dict(nav=NAV[:2]), "get_bluray_menu_open"),
            "vt": (dict(vt=False), "VT-305"),
            "playlist-string": (dict(strings=("bluray-menu-open",)), "bluray-playlist-id"),
            "menu-string": (dict(strings=("bluray-playlist-id",)), "bluray-menu-first"),
        }
        for name, (kw, needle) in cases.items():
            with self.subTest(name):
                r = self.check(self.runtime("miss-" + name, **kw))
                self.assertEqual(r.returncode, 1)
                self.assertIn(needle, r.stderr)

    def test_wrong_architecture_fails_even_with_every_marker(self):
        r = self.check(self.runtime("arm", arch="arm64"), "x86_64")
        self.assertEqual(r.returncode, 1)
        self.assertIn("not x86_64 only", r.stderr)

    def test_a_single_foreign_image_among_x86_64_images_fails(self):
        root = self.runtime("mixed")
        self.dylib(root / "plugins" / "libextra_plugin.dylib", "int e(void){return 0;}\n", "arm64")
        r = self.check(root)
        self.assertEqual(r.returncode, 1)
        self.assertIn("libextra_plugin.dylib", r.stderr)

    def test_missing_plugin_file_fails(self):
        root = self.runtime("nofile")
        (root / "plugins" / "liblibbluray_plugin.dylib").unlink()
        r = self.check(root)
        self.assertEqual(r.returncode, 1)
        self.assertIn("required file missing", r.stderr)

    def test_bad_usage_is_refused(self):
        self.assertEqual(subprocess.run(["bash", str(MARKERS), str(self.tmp), "ppc"], capture_output=True).returncode, 2)


if __name__ == "__main__":
    unittest.main()
