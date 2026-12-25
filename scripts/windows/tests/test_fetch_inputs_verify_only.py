"""Regression test: fetch_inputs.py --verify-only (and --offline) must never delete cached files."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
FETCH = REPO / "scripts" / "windows" / "fetch_inputs.py"


class FetchInputsVerifyOnlyTests(unittest.TestCase):
    def test_verify_only_never_deletes_mismatched_cached_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            cache = t / "cache"
            cache.mkdir()
            cached = cache / "sample.bin"
            original = b"cached-bytes-with-wrong-hash"
            cached.write_bytes(original)

            lock = t / "inputs.lock.json"
            lock.write_text(json.dumps({
                "schema": 1,
                "inputs": {
                    "sample": {
                        "file": "sample.bin",
                        "url": "https://example.invalid/sample.bin",
                        "sha256": "0" * 64,
                        "bytes": len(original),
                        "version": "1.0",
                    }
                }
            }), encoding="utf-8")

            r = subprocess.run(
                [sys.executable, str(FETCH), "--lock", str(lock), "--cache", str(cache), "--verify-only"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            self.assertTrue(cached.is_file(), "fetch_inputs.py --verify-only deleted a mismatched cached file")
            self.assertEqual(cached.read_bytes(), original)


if __name__ == "__main__":
    unittest.main()
