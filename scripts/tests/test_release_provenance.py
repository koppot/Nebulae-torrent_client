
import importlib.util, io, os, struct, subprocess, sys, tarfile, zipfile, tempfile, unittest, json, shutil
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "verify-release-provenance.py"
spec = importlib.util.spec_from_file_location("vrp", SCRIPT)
vrp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vrp)

SHA = "a" * 40
GOOD = {"sha": SHA, "fresh_clone": True, "git_status_before": "", "git_status_after": "",
        "gates": {"baseline_comparison": "passed", "package_manifest": "passed"}, "unverified_items": []}
CLEAN = (SHA + "-clean").encode()
HAVE_7Z = vrp.find_7z() is not None
HAVE_HDIUTIL = sys.platform == "darwin" and shutil.which("hdiutil") is not None


def ar_deb(path, data_tar_gz):
    """A minimal .deb: ar archive of debian-binary, control.tar.gz, data.tar.gz."""
    def member(name, data):
        hdr = f"{name:<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}".encode() + b"`\n"
        return hdr + data + (b"\n" if len(data) % 2 else b"")
    ctl = io.BytesIO()
    with tarfile.open(fileobj=ctl, mode="w:gz") as t:
        i = tarfile.TarInfo("./control"); body = b"Package: nebulae\n"; i.size = len(body)
        t.addfile(i, io.BytesIO(body))
    Path(path).write_bytes(b"!<arch>\n" + member("debian-binary", b"2.0\n")
                           + member("control.tar.gz", ctl.getvalue()) + member("data.tar.gz", data_tar_gz))


def data_tar_gz(payload, member="./usr/bin/nebulae"):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as t:
        i = tarfile.TarInfo(member); i.size = len(payload); i.mode = 0o755
        t.addfile(i, io.BytesIO(payload))
    return buf.getvalue()


def cpio_newc(entries):
    out = b""
    for ino, (name, data) in enumerate(entries, 1):
        nm = name.encode() + b"\0"
        fields = (ino, 0o100755, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(nm), 0)
        out += ("070701" + "".join(f"{v:08X}" for v in fields)).encode() + nm
        out += b"\0" * (-len(out) % 4) + data
        out += b"\0" * (-len(out) % 4)
    nm = b"TRAILER!!!\0"
    out += ("070701" + "".join(f"{v:08X}" for v in (0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, len(nm), 0))).encode() + nm
    return out + b"\0" * (-len(out) % 4)


class T(unittest.TestCase):
    def zip(self, d, name, payload, outname="a.zip", method=zipfile.ZIP_STORED):
        p = Path(d) / outname
        with zipfile.ZipFile(p, "w", method) as z:
            z.writestr(name, payload)
        return str(p)

    def test_clean_passes(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "x/nebulae.exe", b"..." + CLEAN)
            self.assertEqual(vrp.verify(SHA, [a], GOOD), [])

    def test_dirty_or_other_sha_fails(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "nebulae.exe", (SHA + "-dirty").encode())
            self.assertTrue(vrp.verify(SHA, [a], GOOD))
            b = self.zip(d, "nebulae.exe", ("b" * 40 + "-clean").encode())
            self.assertTrue(vrp.verify(SHA, [b], GOOD))

    def test_unreadable_container_fails(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "Nebulae.msi"
            p.write_bytes(b"x")
            self.assertTrue(any("cannot be opened" in e for e in vrp.verify(SHA, [str(p)], GOOD)))
            q = Path(d) / "thing.bin"
            q.write_bytes(b"x")
            self.assertTrue(any("cannot be opened" in e for e in vrp.verify(SHA, [str(q)], GOOD)))

    def test_tar_member_without_id_fails(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "u.tar.gz"
            with tarfile.open(p, "w:gz") as t:
                i = tarfile.TarInfo("Nebulae.app/nebulae"); i.size = 3
                t.addfile(i, io.BytesIO(b"abc"))
            self.assertTrue(vrp.verify(SHA, [str(p)], GOOD))

    def test_record_rules(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "nebulae.exe", CLEAN)
            for bad in (
                {**GOOD, "fresh_clone": False},
                {**GOOD, "git_status_after": " M x"},
                {**GOOD, "gates": {"baseline_comparison": "waived", "package_manifest": "passed"}},
                {**GOOD, "gates": {"baseline_comparison": "passed"}},
                {**GOOD, "unverified_items": [{"name": "ui"}]},
                {**GOOD, "tracked_file_workaround": "tauri.conf.json"},
            ):
                self.assertTrue(vrp.verify(SHA, [a], bad), bad)
            self.assertTrue(vrp.verify(SHA, [a], None))

    def test_only_metadata_files_is_not_a_pass(self):
        with tempfile.TemporaryDirectory() as d:
            sig = Path(d) / "Nebulae-Setup-x64.exe.sig"
            sig.write_bytes(b"x")
            errs = vrp.verify(SHA, [str(sig)], GOOD)
            self.assertTrue(any("no Nebulae binary was read" in e for e in errs), errs)

    def test_metadata_files_are_skipped_beside_a_real_asset(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "nebulae.exe", CLEAN)
            sig = Path(d) / "a.zip.sig"
            sig.write_bytes(b"x")
            self.assertEqual(vrp.verify(SHA, [a, str(sig)], GOOD), [])

    def test_member_escaping_the_extraction_dir_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "../../evil/nebulae.exe", CLEAN)
            errs = vrp.verify(SHA, [a], GOOD)
            self.assertTrue(any("escapes" in e for e in errs), errs)

    def test_installer_named_like_the_product_is_opened_not_scanned_as_the_binary(self):
        # "Nebulae-Setup-x64.exe" once matched the binary-name pattern, so its compressed
        # bytes were judged as if they were nebulae.exe. It is an installer: open it.
        def fake_open(path, out, label, errs):
            (out / "nebulae.exe").write_bytes(b"MZ" + self.payload)
            return True
        for payload, ok in ((CLEAN, True), ((SHA + "-dirty").encode(), False)):
            self.payload = payload
            with tempfile.TemporaryDirectory() as d:
                setup = Path(d) / "Nebulae-Setup-x64.exe"
                setup.write_bytes(b"compressed, no id in these bytes")
                with mock.patch.object(vrp, "_un7z", side_effect=fake_open) as op:
                    errs = vrp.verify(SHA, [str(setup)], GOOD)
                self.assertEqual(op.call_count, 1)
                self.assertEqual(errs == [], ok, errs)

    @unittest.skipUnless(HAVE_7Z, "7z not installed")
    def test_cpio_payload_binary_is_judged_through_7z(self):
        # stands in for the rpm payload: 7z opens the cpio archive
        with tempfile.TemporaryDirectory() as d:
            good = Path(d) / "good.cpio"
            good.write_bytes(cpio_newc([("usr/bin/nebulae", b"ELF" + CLEAN)]))
            self.assertEqual(vrp.verify(SHA, [str(good)], GOOD), [])
            bad = Path(d) / "bad.cpio"
            bad.write_bytes(cpio_newc([("usr/bin/nebulae", b"ELF" + (SHA + "-dirty").encode())]))
            self.assertTrue(any("-dirty" in e for e in vrp.verify(SHA, [str(bad)], GOOD)))
            empty = Path(d) / "empty.cpio"
            empty.write_bytes(cpio_newc([("usr/share/doc", b"x")]))
            self.assertTrue(any("no Nebulae binary found" in e for e in vrp.verify(SHA, [str(empty)], GOOD)))

    def test_bare_platform_binary_asset_is_judged_by_its_bytes(self):
        with tempfile.TemporaryDirectory() as d:
            good = Path(d) / "nebulae-linux-x86_64"
            good.write_bytes(b"ELF" + CLEAN)
            self.assertEqual(vrp.verify(SHA, [str(good)], GOOD), [])
            bad = Path(d) / "nebulae.exe"
            bad.write_bytes(b"MZ" + (SHA + "-dirty").encode())
            self.assertTrue(any("-dirty" in e for e in vrp.verify(SHA, [str(bad)], GOOD)))

    @unittest.skipUnless(HAVE_7Z and HAVE_HDIUTIL, "needs 7z and macOS hdiutil")
    def test_dmg_is_also_readable_through_7z_off_macos(self):
        # 7z opens a dmg to an inner .hfs image, which is a second container
        with tempfile.TemporaryDirectory() as d:
            src = Path(d) / "src" / "Nebulae.app" / "Contents" / "MacOS"
            src.mkdir(parents=True)
            (src / "nebulae").write_bytes(b"\xcf\xfa" + (SHA + "-dirty").encode())
            # the real asset name: it starts like the binary's name but is a dmg, not a bare binary
            dmg = Path(d) / "Nebulae-macOS-arm64.dmg"
            subprocess.run(["hdiutil", "create", "-quiet", "-srcfolder", str(src.parents[2]),
                            "-fs", "HFS+", "-format", "UDZO", str(dmg)], check=True)
            with mock.patch.object(vrp.sys, "platform", "linux"):
                errs = vrp.verify(SHA, [str(dmg)], GOOD)
            self.assertTrue(any("-dirty" in e for e in errs), errs)

    def test_missing_7z_fails_closed(self):
        with tempfile.TemporaryDirectory() as d:
            exe = Path(d) / "Nebulae-Setup-x64.exe"
            exe.write_bytes(b"x")
            with mock.patch.object(vrp, "find_7z", return_value=None):
                errs = vrp.verify(SHA, [str(exe)], GOOD)
            self.assertTrue(any("7z not found" in e for e in errs), errs)

    @unittest.skipUnless(HAVE_7Z, "7z not installed")
    def test_deb_payload_binary_is_judged(self):
        with tempfile.TemporaryDirectory() as d:
            good = Path(d) / "nebulae_good.deb"
            ar_deb(good, data_tar_gz(b"ELF" + CLEAN))
            self.assertEqual(vrp.verify(SHA, [str(good)], GOOD), [])
            bad = Path(d) / "nebulae_bad.deb"
            ar_deb(bad, data_tar_gz(b"ELF" + (SHA + "-dirty").encode()))
            self.assertTrue(any("-dirty" in e for e in vrp.verify(SHA, [str(bad)], GOOD)))

    def test_nested_zip_in_tar_is_opened(self):
        with tempfile.TemporaryDirectory() as d:
            inner = Path(d) / "inner.zip"
            with zipfile.ZipFile(inner, "w") as z:
                z.writestr("nebulae", b"ELF" + (SHA + "-dirty").encode())
            p = Path(d) / "u.tar.gz"
            with tarfile.open(p, "w:gz") as t:
                t.add(inner, arcname="inner.zip")
            self.assertTrue(any("-dirty" in e for e in vrp.verify(SHA, [str(p)], GOOD)))

    @unittest.skipUnless(HAVE_HDIUTIL, "needs macOS hdiutil")
    def test_dmg_app_binary_is_judged(self):
        with tempfile.TemporaryDirectory() as d:
            for tag, payload in (("good", CLEAN), ("bad", (SHA + "-dirty").encode())):
                src = Path(d) / f"src-{tag}" / "Nebulae.app" / "Contents" / "MacOS"
                src.mkdir(parents=True)
                (src / "nebulae").write_bytes(b"\xcf\xfa" + payload)
                dmg = Path(d) / f"{tag}.dmg"
                subprocess.run(["hdiutil", "create", "-quiet", "-srcfolder", str(src.parents[2]),
                                "-fs", "HFS+", "-format", "UDZO", str(dmg)], check=True)
                errs = vrp.verify(SHA, [str(dmg)], GOOD)
                if tag == "good":
                    self.assertEqual(errs, [])
                else:
                    self.assertTrue(any("-dirty" in e for e in errs), errs)

    def test_appimage_offset_is_the_end_of_the_section_headers(self):
        hdr = bytearray(64)
        hdr[:4] = b"\x7fELF"; hdr[4] = 2; hdr[5] = 1
        struct.pack_into("<Q", hdr, 0x28, 1000)
        struct.pack_into("<HH", hdr, 0x3A, 64, 5)
        with tempfile.TemporaryDirectory() as d:
            f = Path(d) / "x.AppImage"
            f.write_bytes(bytes(hdr))
            self.assertEqual(vrp.appimage_offset(f), 1000 + 64 * 5)
            f.write_bytes(b"not elf" * 20)
            with self.assertRaises(ValueError):
                vrp.appimage_offset(f)

    def test_head_check(self):
        errs = []
        with mock.patch.object(vrp.subprocess, "run",
                               return_value=subprocess.CompletedProcess([], 0, stdout="b" * 40 + "\n", stderr="")):
            vrp.check_head(SHA, errs)
        self.assertTrue(any("not the approved SHA" in e for e in errs))
        errs = []
        with mock.patch.object(vrp.subprocess, "run",
                               return_value=subprocess.CompletedProcess([], 0, stdout=SHA + "\n", stderr="")):
            vrp.check_head(SHA, errs)
        self.assertEqual(errs, [])

    def test_record_only_needs_the_record_and_no_assets(self):
        self.assertEqual(vrp.verify(SHA, [], GOOD, record_only=True), [])
        self.assertTrue(vrp.verify(SHA, [], None, record_only=True))
        self.assertTrue(vrp.verify(SHA, [], GOOD))  # assets are required otherwise

    def test_cli_exit_codes_and_record_env(self):
        with tempfile.TemporaryDirectory() as d:
            env = dict(os.environ)
            run = lambda *a, **kw: subprocess.run([sys.executable, str(SCRIPT), *a], capture_output=True, text=True, **kw)
            env["REC"] = json.dumps(GOOD)
            ok = run("--sha", SHA, "--record-env", "REC", "--record-only", env=env)
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            env["REC"] = json.dumps({**GOOD, "fresh_clone": False})
            self.assertEqual(run("--sha", SHA, "--record-env", "REC", "--record-only", env=env).returncode, 1)
            env["REC"] = "{not json"
            bad = run("--sha", SHA, "--record-env", "REC", "--record-only", env=env)
            self.assertEqual(bad.returncode, 1)
            self.assertIn("internal error", bad.stdout)
            env.pop("REC")
            self.assertEqual(run("--sha", SHA, "--record-env", "REC", "--record-only", env=env).returncode, 1)
            self.assertEqual(run("--sha", "abc", "--record-env", "REC", "--record-only", env=env).returncode, 1)


if __name__ == "__main__":
    unittest.main()
