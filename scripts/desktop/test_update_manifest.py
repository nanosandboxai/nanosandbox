"""Tests for scripts/desktop/update-manifest.py (run: python3 -m unittest discover -s scripts/desktop).

testdata/ holds a test-only key pair's public halves and one bundle signed by
`tauri signer sign` with test-updater's private key (not kept).
"""

from __future__ import annotations

import base64
import importlib.util
import io
import json
import shutil
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA = HERE / "testdata"

_spec = importlib.util.spec_from_file_location("update_manifest", HERE / "update-manifest.py")
um = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(um)

PUB = (DATA / "test-updater.pub").read_text()
OTHER_PUB = (DATA / "other-updater.pub").read_text()
BUNDLE = DATA / "bundle.app.tar.gz"
SIG = DATA / "bundle.app.tar.gz.sig"
BASE = "https://github.com/o/r/releases/download/v0.4.0/"


class Ed25519(unittest.TestCase):
    # RFC 8032, section 7.1, TEST 1 (empty message) and TEST 2.
    def test_rfc8032_vectors(self):
        pk = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        sig = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
        self.assertTrue(um.ed25519_verify(pk, b"", sig))
        self.assertFalse(um.ed25519_verify(pk, b"x", sig))
        pk2 = bytes.fromhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
        sig2 = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )
        self.assertTrue(um.ed25519_verify(pk2, bytes([0x72]), sig2))
        self.assertFalse(um.ed25519_verify(pk, bytes([0x72]), sig2))

    def test_malformed_inputs(self):
        self.assertFalse(um.ed25519_verify(b"\0" * 31, b"", b"\0" * 64))
        self.assertFalse(um.ed25519_verify(b"\0" * 32, b"", b"\0" * 63))


class Signature(unittest.TestCase):
    def setUp(self):
        self.key_id, self.key = um.parse_pubkey(PUB)
        self.sig = SIG.read_text()

    def test_tauri_signature_verifies(self):
        trusted = um.verify_signature(self.sig, BUNDLE.read_bytes(), self.key_id, self.key)
        self.assertIn("file:bundle.app.tar.gz", trusted)

    def test_changed_file_refused(self):
        with self.assertRaisesRegex(um.CheckError, "does not match the file"):
            um.verify_signature(self.sig, BUNDLE.read_bytes() + b"x", self.key_id, self.key)

    def test_other_key_refused(self):
        key_id, key = um.parse_pubkey(OTHER_PUB)
        with self.assertRaisesRegex(um.CheckError, "signed with key"):
            um.verify_signature(self.sig, BUNDLE.read_bytes(), key_id, key)

    def test_changed_trusted_comment_refused(self):
        lines = base64.b64decode(self.sig).decode().splitlines()
        lines[2] = lines[2] + "x"
        forged = base64.b64encode(("\n".join(lines) + "\n").encode()).decode()
        with self.assertRaisesRegex(um.CheckError, "trusted comment"):
            um.verify_signature(forged, BUNDLE.read_bytes(), self.key_id, self.key)

    def test_not_base64_refused(self):
        with self.assertRaisesRegex(um.CheckError, "not base64"):
            um.verify_signature("%%%", b"", self.key_id, self.key)

    def test_bad_pubkey_refused(self):
        with self.assertRaises(um.CheckError):
            um.parse_pubkey(base64.b64encode(b"untrusted comment: x\nAAAA\n").decode())


class Build(unittest.TestCase):
    def test_manifest_shape(self):
        m = um.build("v0.4.0", BASE.rstrip("/"), PUB, [("darwin-aarch64", str(BUNDLE), str(SIG))],
                     notes="n", pub_date="2026-12-16T00:00:00Z")
        self.assertEqual(m["version"], "0.4.0")
        self.assertEqual(m["notes"], "n")
        self.assertEqual(m["pub_date"], "2026-12-16T00:00:00Z")
        self.assertEqual(list(m["platforms"]), ["darwin-aarch64"])
        entry = m["platforms"]["darwin-aarch64"]
        self.assertEqual(entry["url"], BASE + "bundle.app.tar.gz")
        self.assertEqual(entry["signature"], SIG.read_text().strip())

    def test_prerelease_refused(self):
        with self.assertRaisesRegex(um.CheckError, "pre-release"):
            um.build("0.4.0-rc.1", BASE, PUB, [("darwin-aarch64", str(BUNDLE), str(SIG))])

    def test_unknown_or_duplicate_platform_refused(self):
        with self.assertRaisesRegex(um.CheckError, "unknown platform"):
            um.build("0.4.0", BASE, PUB, [("windows-x86_64", str(BUNDLE), str(SIG))])
        with self.assertRaisesRegex(um.CheckError, "twice"):
            um.build("0.4.0", BASE, PUB, [("linux-x86_64", str(BUNDLE), str(SIG))] * 2)

    def test_no_platform_refused(self):
        with self.assertRaisesRegex(um.CheckError, "no platform"):
            um.build("0.4.0", BASE, PUB, [])

    def test_wrong_key_names_the_platform(self):
        with self.assertRaisesRegex(um.CheckError, "linux-x86_64: bundle.app.tar.gz"):
            um.build("0.4.0", BASE, OTHER_PUB, [("linux-x86_64", str(BUNDLE), str(SIG))])

    def test_signed_version_is_read_from_the_trusted_comment(self):
        self.assertEqual(um.signed_version("timestamp:1\tfile:a\tversion:0.4.0"), "0.4.0")
        self.assertIsNone(um.signed_version("timestamp:1\tfile:a"))

    def test_is_newer(self):
        self.assertTrue(um.is_newer("0.4.0", None))
        self.assertTrue(um.is_newer("0.4.0", {}))
        self.assertTrue(um.is_newer("0.4.1", {"version": "0.4.0"}))
        self.assertTrue(um.is_newer("0.10.0", {"version": "0.9.9"}))
        self.assertFalse(um.is_newer("0.4.0", {"version": "0.4.0"}))
        self.assertFalse(um.is_newer("0.3.9", {"version": "v0.4.0"}))


class Cli(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.pub = self.tmp / "updater.pub"
        self.pub.write_text(PUB)
        self.out = self.tmp / "latest.json"

    def run_main(self, *extra, version="0.4.0"):
        args = ["--version", version, "--base-url", BASE, "--pubkey", str(self.pub),
                "--platform", "darwin-aarch64", str(BUNDLE), str(SIG), "--out", str(self.out), *extra]
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            rc = um.main(args)
        return rc, out.getvalue(), err.getvalue()

    def test_writes_manifest(self):
        rc, out, _ = self.run_main()
        self.assertEqual(rc, 0)
        self.assertIn("wrote", out)
        self.assertEqual(json.loads(self.out.read_text())["version"], "0.4.0")

    def test_missing_current_file_means_none_published(self):
        rc, _, _ = self.run_main("--current", str(self.tmp / "absent.json"))
        self.assertEqual(rc, 0)
        self.assertTrue(self.out.exists())

    def test_not_newer_skips_without_writing(self):
        current = self.tmp / "current.json"
        current.write_text(json.dumps({"version": "0.5.0", "platforms": {}}))
        rc, out, _ = self.run_main("--current", str(current))
        self.assertEqual(rc, 0)
        self.assertIn("skip:", out)
        self.assertFalse(self.out.exists())

    def test_failed_check_writes_nothing(self):
        self.pub.write_text(OTHER_PUB)
        rc, _, err = self.run_main()
        self.assertEqual(rc, 1)
        self.assertIn("error:", err)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
