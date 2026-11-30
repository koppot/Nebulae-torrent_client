#!/usr/bin/env python3
"""release.yml aggregate: the release is a draft, the manifest needs only the
platforms this workflow builds and is never attached as latest.json, and neither
the release body nor the Discord post names a platform without its assets.

The Windows leg is gone from release.yml; the manual provenance-gated process
adds the Windows assets and the final latest.json
(scripts/generate-updater-manifest.py).

Run: python3 -m pytest scripts/tests/test_release_aggregate_draft.py
"""
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WF = ROOT / ".github" / "workflows" / "release.yml"
DOC = yaml.safe_load(WF.read_text(encoding="utf-8"))
BUILT_PLATFORMS = {"darwin-aarch64", "darwin-x86_64", "linux-x86_64"}


def step(job, needle):
    for s in DOC["jobs"][job]["steps"]:
        if needle in s.get("name", ""):
            return s
    raise AssertionError(f"no step named like {needle!r} in {job}")


def inline_python(run):
    m = re.search(r"python3 -c '\n(.*?)\n\s*'", run, re.S)
    assert m, "no inline python3 -c block"
    return m.group(1)


def run_python(code, cwd, env):
    full = dict(os.environ)
    full.update(env)
    return subprocess.run([sys.executable, "-c", code], cwd=cwd, env=full, capture_output=True, text=True, timeout=60)


def touch(base, rel, content="x"):
    p = Path(base) / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8")


def make_sigs(tmp, which):
    names = {
        "darwin-aarch64": "artifacts/mac-arm64/Nebulae-macOS-arm64.dmg-app.tar.gz.sig",
        "darwin-x86_64": "artifacts/mac-x64/Nebulae-macOS-x64.dmg-app.tar.gz.sig",
        "linux-x86_64": "artifacts/linux/Nebulae-Linux-x86_64.AppImage.tar.gz.sig",
        "windows-x86_64": "artifacts/win/Nebulae-Setup-x64.exe.sig",
    }
    for p in which:
        touch(tmp, names[p], "sig-" + p)


class CreateReleaseIsDraft(unittest.TestCase):
    def test_release_is_created_and_edited_as_a_draft(self):
        run = step("create-release", "Create GitHub release")["run"]
        creates = [l for l in run.splitlines() if "gh release create" in l]
        edits = [l for l in run.splitlines() if "gh release edit" in l]
        self.assertTrue(creates and edits)
        for l in creates + edits:
            self.assertIn("--draft", l)

    def test_no_step_publishes_the_release(self):
        text = WF.read_text(encoding="utf-8")
        self.assertNotIn("--draft=false", text)
        self.assertNotIn("--prerelease=false --draft", text)


class AggregateManifest(unittest.TestCase):
    def setUp(self):
        self.run = step("aggregate-release", "updater manifest")["run"]
        self.code = inline_python(self.run)

    def _generate(self, sigs):
        with tempfile.TemporaryDirectory() as tmp:
            make_sigs(tmp, sigs)
            r = run_python(self.code, tmp, {"TAG": "v0.2.9-rc1", "APP_VERSION": "0.2.9"})
            files = sorted(p.name for p in Path(tmp).glob("*.json"))
            data = None
            if (Path(tmp) / "latest-no-windows.json").exists():
                data = json.loads((Path(tmp) / "latest-no-windows.json").read_text())
            return r, files, data

    def test_requires_exactly_the_platforms_this_workflow_builds(self):
        r, files, data = self._generate(sorted(BUILT_PLATFORMS))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(set(data["platforms"]), BUILT_PLATFORMS)

    def test_a_missing_built_platform_fails_the_step(self):
        for gone in sorted(BUILT_PLATFORMS):
            r, files, data = self._generate(sorted(BUILT_PLATFORMS - {gone}))
            self.assertNotEqual(r.returncode, 0, gone)
            self.assertEqual(files, [], gone)

    def test_no_windows_entry_is_needed(self):
        r, _files, data = self._generate(sorted(BUILT_PLATFORMS))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("windows-x86_64", data["platforms"])

    def test_the_manifest_is_never_written_or_uploaded_as_latest_json(self):
        r, files, _ = self._generate(sorted(BUILT_PLATFORMS))
        self.assertEqual(files, ["latest-no-windows.json"])
        uploads = [l for l in self.run.splitlines() if "gh release upload" in l]
        self.assertEqual(len(uploads), 1, uploads)
        self.assertIn("latest-no-windows.json", uploads[0])
        self.assertIsNone(re.search(r"(?<![-\w])latest\.json", uploads[0]), uploads[0])


class BodyAndAnnouncement(unittest.TestCase):
    def test_release_body_names_no_windows_asset(self):
        run = step("create-release", "Create GitHub release")["run"]
        body = run.split("<<'BODY'", 1)[1].split("BODY", 1)[0]
        for word in ("Windows", "Nebulae-Setup-x64.exe", "nebulae.exe", "WINDOWS-SIGNING-STATUS"):
            self.assertNotIn(word, body)
        self.assertIn("Nebulae-macOS-arm64.dmg", body)
        self.assertIn("Nebulae-macOS-x64.dmg", body)
        self.assertIn("Nebulae-Linux-x86_64.deb", body)

    def _announce(self, assets):
        step_ = step("aggregate-release", "Discord")
        code = inline_python(step_["run"])
        got = {}

        class H(BaseHTTPRequestHandler):
            def do_POST(self):
                got["payload"] = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                self.send_response(204)
                self.end_headers()

            def log_message(self, *a):
                pass

        srv = HTTPServer(("127.0.0.1", 0), H)
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                for a in assets:
                    touch(tmp, "artifacts/x/" + a)
                r = run_python(code, tmp, {"TAG": "v0.2.9-rc1", "ANNOUNCEMENT_WEBHOOK": f"http://127.0.0.1:{srv.server_port}/"})
        finally:
            srv.shutdown()
        return r, got.get("payload")

    LINUX = ["Nebulae-Linux-x86_64.deb", "Nebulae-Linux-x86_64.rpm", "Nebulae-Linux-x86_64.AppImage"]
    ARM = ["Nebulae-macOS-arm64.dmg", "Nebulae-macOS-arm64.dmg-app.zip"]
    INTEL = ["Nebulae-macOS-x64.dmg", "Nebulae-macOS-x64.dmg-app.zip"]
    WIN = ["Nebulae-Setup-x64.exe", "nebulae.exe"]

    def test_discord_names_no_windows_when_no_windows_asset_is_present(self):
        r, p = self._announce(self.LINUX + self.ARM + self.INTEL)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        blob = json.dumps(p)
        self.assertNotIn("Windows", blob)
        self.assertNotIn("Nebulae-Setup-x64.exe", blob)
        self.assertNotIn("nebulae.exe", blob)
        self.assertIn("Nebulae-macOS-x64.dmg", blob)

    def test_discord_names_only_platforms_whose_assets_are_present(self):
        r, p = self._announce(self.LINUX + self.ARM)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        blob = json.dumps(p)
        self.assertNotIn("Intel", blob)
        self.assertNotIn("Nebulae-macOS-x64", blob)
        self.assertIn("Nebulae-macOS-arm64.dmg", blob)

    def test_discord_does_name_windows_when_its_assets_are_present(self):
        r, p = self._announce(self.LINUX + self.ARM + self.WIN)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("Nebulae-Setup-x64.exe", json.dumps(p))

    def test_discord_does_not_announce_when_nothing_is_present(self):
        r, p = self._announce([])
        self.assertNotEqual(r.returncode, 0)
        self.assertIsNone(p)


if __name__ == "__main__":
    unittest.main()
