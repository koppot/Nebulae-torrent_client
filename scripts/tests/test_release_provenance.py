import importlib.util, io, tarfile, zipfile, tempfile, unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("vrp", Path(__file__).resolve().parents[1] / "verify-release-provenance.py")
vrp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vrp)

SHA = "a" * 40
GOOD = {"sha": SHA, "fresh_clone": True, "git_status_before": "", "git_status_after": "",
        "gates": {"baseline_comparison": "passed", "package_manifest": "passed"}, "unverified_items": []}


class T(unittest.TestCase):
    def zip(self, d, name, payload):
        p = Path(d) / "a.zip"
        with zipfile.ZipFile(p, "w") as z:
            z.writestr(name, payload)
        return str(p)

    def test_clean_passes(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "x/nebulae.exe", b"..." + (SHA + "-clean").encode())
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

    def test_tar_member_without_id_fails(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "u.tar.gz"
            with tarfile.open(p, "w:gz") as t:
                i = tarfile.TarInfo("Nebulae.app/nebulae"); i.size = 3
                t.addfile(i, io.BytesIO(b"abc"))
            self.assertTrue(vrp.verify(SHA, [str(p)], GOOD))

    def test_record_rules(self):
        with tempfile.TemporaryDirectory() as d:
            a = self.zip(d, "nebulae.exe", (SHA + "-clean").encode())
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


if __name__ == "__main__":
    unittest.main()
