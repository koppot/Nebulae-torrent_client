"""Tests for the WebView2 offline installer pin and local cache seeding."""
import hashlib
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SCRIPTS_WIN = REPO / "scripts" / "windows"
if str(SCRIPTS_WIN) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_WIN))

import pin_webview2_cache as pw  # noqa: E402

EXPECTED_SHA = "3676000d661ef2532b384d985c4e508862f3f7c0426a9e7c66895c28d9f0c8ac"
EXPECTED_BYTES = 295200992
EXPECTED_GUID = "dce095bb-66f3-4fd6-b0f0-fe4592ee7bc4"


class WebView2PinTests(unittest.TestCase):
    def test_lock_and_expected_values_agree_on_approved_pin(self):
        pin = pw.load_agreed_pin()
        self.assertEqual(pin["sha256"], EXPECTED_SHA)
        self.assertEqual(pin["bytes"], EXPECTED_BYTES)
        self.assertEqual(pin["guid"], EXPECTED_GUID)

    def test_seed_tauri_cache_verifies_and_copies_pinned_file(self):
        payload = b"mock-webview2-installer-bytes"
        digest = hashlib.sha256(payload).hexdigest()
        guid = "11111111-2222-3333-4444-555555555555"
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            lock = t / "inputs.lock.json"
            exp = t / "expected-values.json"
            cache = t / "cache"
            tauri_cache = t / "tauri"
            cache.mkdir()
            lock.write_text(json.dumps({
                "inputs": {
                    pw.LOCK_KEY: {
                        "file": "MicrosoftEdgeWebView2RuntimeInstallerX64.exe",
                        "url": f"https://example.invalid/files/{guid}/MicrosoftEdgeWebView2RuntimeInstallerX64.exe",
                        "sha256": digest,
                        "bytes": len(payload),
                    }
                }
            }), encoding="utf-8")
            exp.write_text(json.dumps({
                "pinned": {
                    pw.EXPECTED_KEY: {
                        "size": len(payload),
                        "sha256": digest,
                    }
                }
            }), encoding="utf-8")

            # Missing cache copy must fail.
            with self.assertRaises(pw.PinError):
                pw.seed_tauri_cache(cache, tauri_cache, lock, exp)

            # Corrupt cache copy must fail.
            src = cache / "MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
            src.write_bytes(b"corrupt")
            with self.assertRaises(pw.PinError):
                pw.seed_tauri_cache(cache, tauri_cache, lock, exp)

            # Valid cache copy seeds Tauri's GUID directory.
            src.write_bytes(payload)
            dst = pw.seed_tauri_cache(cache, tauri_cache, lock, exp)
            self.assertEqual(dst, tauri_cache / "x64" / guid / "MicrosoftEdgeWebView2RuntimeInstallerX64.exe")
            self.assertEqual(dst.read_bytes(), payload)


if __name__ == "__main__":
    unittest.main()
