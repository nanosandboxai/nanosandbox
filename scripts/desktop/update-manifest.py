#!/usr/bin/env python3
"""Build the desktop app's update manifest (`latest.json`) for the Tauri updater.

Plan: docs/plans/2026-12-16-desktop-and-runtime-updates.md (U1, decisions D1/D2).

Every platform's updater bundle is checked against its `.sig` (the minisign
signature `tauri build` writes when `createUpdaterArtifacts` is on) and the
updater public key, so a manifest is only ever written for bundles the
installed apps will accept. Standard library only (a small Ed25519 verifier
below), so it runs on any CI runner without extra packages.

    update-manifest.py --version 0.4.0 \\
        --base-url https://github.com/OWNER/REPO/releases/download/v0.4.0/ \\
        --pubkey desktop/src-tauri/updater.pub \\
        --platform darwin-aarch64 dist/nanosandbox-desktop-darwin-arm64.app.tar.gz dist/....app.tar.gz.sig \\
        --platform linux-x86_64 dist/nanosandbox-desktop-linux-amd64.AppImage dist/....AppImage.sig \\
        [--current current-latest.json] [--notes TEXT] [--pub-date RFC3339] \\
        --out latest.json

`--pubkey` holds the key as `tauri signer generate` writes it (base64 of the
minisign public key file), the same string the app embeds. `--current` is the
manifest published now: when its version is not lower than `--version`, nothing
is written and the script prints `skip:` (a patch release of an older line, or
a re-run, must never move installed apps backwards). A pre-release version
(`1.2.3-rc.1`) is refused: the stable manifest carries stable versions only.

Exit status: 0 written or skipped, 1 a check failed, 2 bad arguments.
"""

from __future__ import annotations

import argparse
import base64
import datetime as _dt
import hashlib
import json
import os
import re
import sys

# ─── Ed25519 verification (RFC 8032, section 5.1.7) ─────────────────────────

_P = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_SQRT_M1 = pow(2, (_P - 1) // 4, _P)


def _add(a, b):
    x1, y1, z1, t1 = a
    x2, y2, z2, t2 = b
    A = (y1 - x1) * (y2 - x2) % _P
    B = (y1 + x1) * (y2 + x2) % _P
    C = 2 * t1 * t2 * _D % _P
    Dd = 2 * z1 * z2 % _P
    E, F, G, H = B - A, Dd - C, Dd + C, B + A
    return (E * F % _P, G * H % _P, F * G % _P, E * H % _P)


def _mul(s, pt):
    q = (0, 1, 1, 0)
    while s:
        if s & 1:
            q = _add(q, pt)
        pt = _add(pt, pt)
        s >>= 1
    return q


def _equal(a, b):
    x1, y1, z1, _ = a
    x2, y2, z2, _ = b
    return (x1 * z2 - x2 * z1) % _P == 0 and (y1 * z2 - y2 * z1) % _P == 0


def _recover_x(y, sign):
    if y >= _P:
        return None
    x2 = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P)
    if x2 == 0:
        return None if sign else 0
    x = pow(x2, (_P + 3) // 8, _P)
    if (x * x - x2) % _P != 0:
        x = x * _SQRT_M1 % _P
    if (x * x - x2) % _P != 0:
        return None
    if (x & 1) != sign:
        x = _P - x
    return x


def _decompress(b):
    if len(b) != 32:
        return None
    y = int.from_bytes(b, "little")
    sign = y >> 255
    y &= (1 << 255) - 1
    x = _recover_x(y, sign)
    if x is None:
        return None
    return (x, y, 1, x * y % _P)


_G = _decompress(
    (4 * pow(5, _P - 2, _P) % _P).to_bytes(32, "little")
)


def ed25519_verify(public: bytes, msg: bytes, sig: bytes) -> bool:
    """Whether `sig` is a valid Ed25519 signature of `msg` by `public`."""
    if len(public) != 32 or len(sig) != 64:
        return False
    A = _decompress(public)
    R = _decompress(sig[:32])
    if A is None or R is None:
        return False
    s = int.from_bytes(sig[32:], "little")
    if s >= _L:
        return False
    h = int.from_bytes(hashlib.sha512(sig[:32] + public + msg).digest(), "little") % _L
    return _equal(_mul(s, _G), _add(R, _mul(h, A)))


# ─── minisign (the format of Tauri's keys and signatures) ───────────────────


class CheckError(Exception):
    """A check failed; the message says which and why."""


def _b64_text(value: str, what: str) -> str:
    try:
        return base64.b64decode(value.strip(), validate=True).decode("utf-8")
    except (ValueError, UnicodeDecodeError) as e:
        raise CheckError(f"{what} is not base64 of a minisign file: {e}") from None


def parse_pubkey(tauri_pubkey: str) -> tuple[bytes, bytes]:
    """(key id, 32-byte key) from a Tauri public key string."""
    lines = _b64_text(tauri_pubkey, "the public key").splitlines()
    if len(lines) < 2 or not lines[0].startswith("untrusted comment:"):
        raise CheckError("the public key is not a minisign public key file")
    raw = base64.b64decode(lines[1])
    if len(raw) != 42 or raw[:2] != b"Ed":
        raise CheckError("the public key is not an Ed25519 minisign key")
    return raw[2:10], raw[10:]


def verify_signature(tauri_sig: str, data: bytes, key_id: bytes, key: bytes) -> str:
    """Check a Tauri `.sig` (base64 of a minisign signature file) over `data`.

    Returns the trusted comment. Raises CheckError on any mismatch."""
    lines = _b64_text(tauri_sig, "the signature").splitlines()
    if len(lines) < 4 or not lines[0].startswith("untrusted comment:"):
        raise CheckError("the signature is not a minisign signature file")
    raw = base64.b64decode(lines[1])
    if len(raw) != 74:
        raise CheckError("the signature line has the wrong length")
    alg, sig_key_id, sig = raw[:2], raw[2:10], raw[10:]
    if sig_key_id != key_id:
        raise CheckError(
            f"signed with key {sig_key_id[::-1].hex().upper()}, "
            f"expected {key_id[::-1].hex().upper()}"
        )
    if alg == b"ED":
        message = hashlib.blake2b(data, digest_size=64).digest()
    elif alg == b"Ed":
        message = data
    else:
        raise CheckError(f"unknown signature algorithm {alg!r}")
    if not ed25519_verify(key, message, sig):
        raise CheckError("the signature does not match the file")
    prefix = "trusted comment: "
    if not lines[2].startswith(prefix):
        raise CheckError("the signature has no trusted comment")
    trusted = lines[2][len(prefix):]
    global_sig = base64.b64decode(lines[3])
    if not ed25519_verify(key, sig + trusted.encode("utf-8"), global_sig):
        raise CheckError("the trusted comment's signature does not match")
    return trusted


# ─── manifest ───────────────────────────────────────────────────────────────

_SEMVER = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$")
PLATFORMS = ("darwin-aarch64", "darwin-x86_64", "linux-x86_64", "linux-aarch64")


def parse_version(v: str) -> tuple[int, int, int, str | None]:
    m = _SEMVER.match(v.strip())
    if not m:
        raise CheckError(f"{v!r} is not a SemVer version")
    return int(m[1]), int(m[2]), int(m[3]), m[4]


def build(version, base_url, pubkey, platforms, notes=None, pub_date=None):
    """The manifest dict. `platforms`: [(name, asset path, sig path)]."""
    if parse_version(version)[3] is not None:
        raise CheckError(f"{version} is a pre-release; the stable manifest takes stable versions only")
    if not platforms:
        raise CheckError("no platform given")
    key_id, key = parse_pubkey(pubkey)
    if not base_url.endswith("/"):
        base_url += "/"
    out = {}
    for name, asset, sig_path in platforms:
        if name not in PLATFORMS:
            raise CheckError(f"unknown platform {name!r} (one of {', '.join(PLATFORMS)})")
        if name in out:
            raise CheckError(f"platform {name} given twice")
        with open(sig_path, encoding="utf-8") as f:
            sig = f.read().strip()
        with open(asset, "rb") as f:
            data = f.read()
        try:
            trusted = verify_signature(sig, data, key_id, key)
            signed = signed_version(trusted)
            if signed is not None and signed.lstrip("v") != version.lstrip("v"):
                # The app's updater refuses this pairing (an old bundle
                # announced as a new version), so never publish it.
                raise CheckError(f"signed for version {signed}, not {version.lstrip('v')}")
        except CheckError as e:
            raise CheckError(f"{name}: {os.path.basename(asset)}: {e}") from None
        out[name] = {"signature": sig, "url": base_url + os.path.basename(asset)}
    manifest = {"version": version.lstrip("v")}
    if notes:
        manifest["notes"] = notes
    manifest["pub_date"] = pub_date or _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    manifest["platforms"] = out
    return manifest


def signed_version(trusted_comment: str) -> str | None:
    """The `version:` field newer Tauri CLIs put in the trusted comment."""
    for field in trusted_comment.split("\t"):
        if field.startswith("version:"):
            return field[len("version:"):]
    return None


def is_newer(version: str, current: dict | None) -> bool:
    """Whether `version` is higher than the published manifest's."""
    if not current or "version" not in current:
        return True
    return parse_version(version)[:3] > parse_version(current["version"])[:3]


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--version", required=True)
    ap.add_argument("--base-url", required=True, help="release download URL the asset names are appended to")
    ap.add_argument("--pubkey", required=True, help="file with the Tauri updater public key")
    ap.add_argument("--platform", nargs=3, action="append", default=[],
                    metavar=("NAME", "ASSET", "SIG"))
    ap.add_argument("--current", help="the manifest published now (missing file: none yet)")
    ap.add_argument("--notes")
    ap.add_argument("--pub-date")
    ap.add_argument("--out", required=True)
    args = ap.parse_args(argv)
    try:
        current = None
        if args.current and os.path.exists(args.current):
            with open(args.current, encoding="utf-8") as f:
                current = json.load(f)
        if not is_newer(args.version, current):
            print(f"skip: the published manifest has {current['version']}, not lower than {args.version}")
            return 0
        with open(args.pubkey, encoding="utf-8") as f:
            pubkey = f.read()
        manifest = build(args.version, args.base_url, pubkey,
                         [tuple(p) for p in args.platform], args.notes, args.pub_date)
    except (CheckError, OSError, json.JSONDecodeError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2)
        f.write("\n")
    print(f"wrote {args.out}: {manifest['version']} for {', '.join(manifest['platforms'])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
