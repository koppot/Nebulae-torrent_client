#!/usr/bin/env python3
"""scripts/macos/smoke-headless.sh: headless smoke check of a built app (Intel build evidence).

Fixtures are real Mach-O files built with clang for the host architecture, so the
daemon in them can really run; the wrong-architecture cases ask for the other arch.

Run: python3 -m pytest scripts/tests/test_macos_smoke_headless.py
"""
import platform
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SMOKE = ROOT / "scripts" / "macos" / "smoke-headless.sh"
HOST = {"arm64": "arm64", "x86_64": "x86_64"}.get(platform.machine(), "")
OTHER = "x86_64" if HOST == "arm64" else "arm64"
NAV = ["libvlc_media_player_navigate_menu", "libvlc_media_player_get_bluray_playlist_id",
       "libvlc_media_player_get_bluray_menu_open"]
VT = "VTDecompressionSessionCanAcceptFormatDescription"
DAEMON_OK = '#include <stdio.h>\n#include <string.h>\nint main(int c,char**v){if(c>1&&!strcmp(v[1],"--version")){puts("transmission-daemon 4.1.3 (fixture)");return 0;}return 1;}\n'
DAEMON_BAD = "int main(void){return 1;}\n"


def cc(out, source, arch, *flags):
    out.parent.mkdir(parents=True, exist_ok=True)
    c = out.with_name(out.name + ".c")
    c.write_text(source)
    ident = ["-install_name", "@rpath/" + out.name] if "-dynamiclib" in flags and "-install_name" not in flags else []
    r = subprocess.run(["clang", "-arch", arch, *flags, *ident, "-o", str(out), str(c)], capture_output=True, text=True)
    c.unlink()
    if r.returncode != 0:
        raise unittest.SkipTest(f"cannot build fixture: {r.stderr[:200]}")


@unittest.skipUnless(sys.platform == "darwin" and HOST and shutil.which("clang") and shutil.which("dyld_info"),
                     "builds and runs real Mach-O fixtures")
class SmokeHeadless(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="nebulae_smoke_"))
        cls.n = 0

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def app(self, arch=HOST, daemon=DAEMON_OK, daemon_count=1, markers=True, extra=None):
        type(self).n += 1
        app = self.tmp / f"case{self.n}" / "Nebulae.app"
        self.sentinel = self.tmp / f"case{self.n}.launched"
        contents = app / "Contents"
        contents.mkdir(parents=True)
        (contents / "Info.plist").write_bytes(plistlib.dumps({"CFBundleExecutable": "nebulae"}))
        cc(contents / "MacOS" / "nebulae",
           f'#include <stdio.h>\nint main(void){{FILE*f=fopen("{self.sentinel}","w");if(f)fclose(f);return 0;}}\n', arch)
        res = contents / "Resources" / "resources"
        for i in range(daemon_count):
            cc(res / "engine" / ("transmission" if i == 0 else f"t{i}") / "transmission-daemon", daemon, arch)
        vlc = res / "vlc"
        nav = "".join(f"int {s}(void){{return 1;}}\n" for s in NAV) if markers else "int other(void){return 0;}\n"
        cc(vlc / "lib" / "libvlc.5.dylib", nav, arch, "-dynamiclib")
        cc(vlc / "plugins" / "libvideotoolbox_plugin.dylib",
           f"int {VT}(void){{return 1;}}\n" if markers else "int other(void){return 0;}\n", arch, "-dynamiclib")
        strings = 'const char *a="bluray-playlist-id";const char *b="bluray-menu-open";\n' if markers else "int other(void){return 0;}\n"
        cc(vlc / "plugins" / "liblibbluray_plugin.dylib", strings, arch, "-dynamiclib")
        if extra:
            extra(app)
        return app

    def run_smoke(self, app, arch=HOST):
        return subprocess.run(["bash", str(SMOKE), str(app), "--arch", arch], capture_output=True, text=True, timeout=180)

    def test_good_app_passes_and_is_labelled_unverified(self):
        r = self.run_smoke(self.app())
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("SMOKE PASSED", r.stdout)
        self.assertIn("UNVERIFIED", r.stdout)
        self.assertIn("transmission-daemon 4.1.3", r.stdout)

    def test_the_app_is_never_launched(self):
        app = self.app()
        self.run_smoke(app)
        self.assertFalse(self.sentinel.exists(), "the main executable must not be run")
        body = SMOKE.read_text()
        self.assertNotIn("open -", body)
        self.assertNotIn("Contents/MacOS/$EXE_NAME\" ", body.replace('-f "$APP/Contents/MacOS/$EXE_NAME" ]', ""))

    def test_wrong_architecture_fails(self):
        r = self.run_smoke(self.app(), OTHER)
        self.assertEqual(r.returncode, 1)
        self.assertIn("SMOKE FAILED", r.stderr)
        self.assertIn(f"not every Mach-O file is {OTHER} only", r.stderr)

    def test_one_foreign_image_in_an_otherwise_good_app_fails_and_is_named(self):
        app = self.app(extra=lambda a: cc(a / "Contents" / "Resources" / "resources" / "vlc" / "plugins" / "libstray_plugin.dylib",
                                          "int s(void){return 0;}\n", OTHER, "-dynamiclib"))
        r = self.run_smoke(app)
        self.assertEqual(r.returncode, 1)
        self.assertIn("libstray_plugin.dylib", r.stderr)

    def test_a_missing_linked_library_fails(self):
        def add(app):
            d = self.tmp / "dep"
            d.mkdir(exist_ok=True)
            lib = d / "libgone.dylib"
            cc(lib, "int gone(void){return 1;}\n", HOST, "-dynamiclib", "-install_name", "@rpath/libgone.dylib")
            res = app / "Contents" / "Resources" / "resources" / "vlc" / "plugins" / "libneedsgone_plugin.dylib"
            cc(res, "int gone(void);int user(void){return gone();}\n", HOST, "-dynamiclib", str(lib))
            lib.unlink()
        r = self.run_smoke(self.app(extra=add))
        self.assertEqual(r.returncode, 1)
        self.assertIn("missing or external library", r.stderr)
        self.assertIn("libgone.dylib", r.stdout + r.stderr)

    def test_an_external_library_path_fails(self):
        def add(app):
            res = app / "Contents" / "Resources" / "resources" / "vlc" / "plugins" / "libext_plugin.dylib"
            cc(res, "int e(void){return 0;}\n", HOST, "-dynamiclib", "-Wl,-reexport_library,/usr/lib/libz.dylib")
            subprocess.run(["install_name_tool", "-change", "/usr/lib/libz.1.dylib", "/opt/homebrew/lib/libz.1.dylib", str(res)],
                           capture_output=True)
        r = self.run_smoke(self.app(extra=add))
        self.assertEqual(r.returncode, 1)
        self.assertIn("missing or external library", r.stderr)

    def test_a_daemon_whose_version_command_fails_fails(self):
        r = self.run_smoke(self.app(daemon=DAEMON_BAD))
        self.assertEqual(r.returncode, 1)
        self.assertIn("--version failed", r.stderr)

    def test_a_missing_or_duplicated_daemon_fails(self):
        r = self.run_smoke(self.app(daemon_count=0))
        self.assertEqual(r.returncode, 1)
        self.assertIn("found 0", r.stderr)
        r = self.run_smoke(self.app(daemon_count=2))
        self.assertEqual(r.returncode, 1)
        self.assertIn("found 2", r.stderr)

    def test_unmodified_vlc_fails(self):
        r = self.run_smoke(self.app(markers=False))
        self.assertEqual(r.returncode, 1)
        self.assertIn("not the patched Nebulae runtime", r.stderr)
        self.assertIn("SMOKE FAILED", r.stderr)

    def test_every_failure_is_reported_in_one_run(self):
        r = self.run_smoke(self.app(daemon=DAEMON_BAD, markers=False))
        self.assertEqual(r.returncode, 1)
        self.assertIn("--version failed", r.stderr)
        self.assertIn("not the patched Nebulae runtime", r.stderr)

    def test_usage_errors(self):
        self.assertEqual(subprocess.run(["bash", str(SMOKE)], capture_output=True).returncode, 2)
        self.assertEqual(subprocess.run(["bash", str(SMOKE), str(self.tmp), "--arch", "ppc"], capture_output=True).returncode, 2)


if __name__ == "__main__":
    unittest.main()
