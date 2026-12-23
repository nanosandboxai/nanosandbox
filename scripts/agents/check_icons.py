#!/usr/bin/env python3
"""Validate the code-agent profile registry (registries/agents/).

Checks that agents.yaml is well-formed, that its ids match
config/agent_defaults.yaml and registries/models/models.json, that every
icon (and its -64/-256 PNG rasters) exists with the right size, and that no
SVG can run script or load external resources.

Usage: python3 scripts/agents/check_icons.py   (exit 1 and print errors on failure)
"""

from __future__ import annotations

import json
import re
import struct
import sys
import unicodedata
import xml.etree.ElementTree as ET
from pathlib import Path

import yaml

REQUIRED = ("id", "display_name", "vendor", "homepage", "glyph", "icon", "icon_source")
SOURCE_KINDS = {"official", "community", "nanosandbox-badge"}
HEX = re.compile(r"^#[0-9A-Fa-f]{6}$")
# Only plain drawing elements are allowed (an allowlist is stronger than a
# denylist: it also rules out <a>, <animate>, <set>, <image>, <use>, ...).
ALLOWED_ELEMENTS = {
    "svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon",
    "defs", "clipPath", "mask", "linearGradient", "radialGradient", "stop", "style", "title",
}
URL_FN = re.compile(r"url\(\s*['\"]?\s*([^'\")\s]*)", re.I)


def _png_size(path: Path) -> tuple[int, int] | None:
    data = path.read_bytes()[:24]
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", data[16:24])


def _svg_errors(path: Path) -> list[str]:
    name = path.name
    text = path.read_text(encoding="utf-8")
    errors = []
    # ElementTree silently drops processing instructions and expands DTDs, so
    # check the raw text for them first.
    if re.search(r"<\?(?!xml\s)", text):
        errors.append(f"{name}: processing instruction (e.g. <?xml-stylesheet?>) is not allowed")
    if "<!DOCTYPE" in text or "<!ENTITY" in text:
        errors.append(f"{name}: <!DOCTYPE>/<!ENTITY> is not allowed")
    try:
        root = ET.fromstring(text)
    except ET.ParseError as exc:
        return [f"{name}: not valid XML ({exc})"]
    if not root.tag.endswith("svg"):
        errors.append(f"{name}: root element is not <svg>")
    for el in root.iter():
        tag = el.tag.rsplit("}", 1)[-1]
        if tag not in ALLOWED_ELEMENTS:
            errors.append(f"{name}: element <{tag}> is not allowed")
        if tag == "style" and el.text and "\\" in el.text:
            errors.append(f"{name}: CSS escape sequence in <style>")
        if "\\" in el.attrib.get("style", ""):
            errors.append(f"{name}: CSS escape sequence in style attribute")
        if tag == "script":
            errors.append(f"{name}: contains <script>")
        if tag == "foreignObject":
            errors.append(f"{name}: contains <foreignObject>")
        if tag == "style" and el.text and "@import" in el.text:
            errors.append(f"{name}: <style> uses @import")
        for attr, value in el.attrib.items():
            local = attr.rsplit("}", 1)[-1]
            if local.lower().startswith("on"):
                errors.append(f"{name}: event handler attribute {local!r}")
            if local == "href" and not value.startswith("#"):
                errors.append(f"{name}: external href {value!r}")
        for chunk in [el.text or "", *el.attrib.values()]:
            for target in URL_FN.findall(chunk):
                if not target.startswith("#"):
                    errors.append(f"{name}: external url({target})")
    return errors


def check(registry: Path, repo_root: Path) -> list[str]:
    errors: list[str] = []
    data = yaml.safe_load((registry / "agents.yaml").read_text(encoding="utf-8"))
    agents = data.get("agents") or []
    if data.get("version") != 1:
        errors.append("agents.yaml: version must be 1")

    glyphs: dict[str, str] = {}
    for a in agents:
        aid = a.get("id", "?")
        for key in REQUIRED:
            if key not in a:
                errors.append(f"{aid}: missing {key}")
        color = a.get("color")
        if color is not None and not HEX.match(str(color)):
            errors.append(f"{aid}: color must be '#RRGGBB' or null, got {color!r}")
        glyph = str(a.get("glyph", ""))
        if len(glyph) != 1 or unicodedata.east_asian_width(glyph) not in ("N", "Na"):
            errors.append(f"{aid}: glyph must be one narrow/neutral-width character, got {glyph!r}")
        if glyph in glyphs:
            errors.append(f"{aid}: glyph {glyph!r} already used by {glyphs[glyph]}")
        glyphs[glyph] = aid
        src = a.get("icon_source") or {}
        if src.get("kind") not in SOURCE_KINDS:
            errors.append(f"{aid}: icon_source.kind must be one of {sorted(SOURCE_KINDS)}")
        for key in ("url", "retrieved", "terms"):
            if not src.get(key):
                errors.append(f"{aid}: icon_source.{key} missing")

        for field in ("icon", "icon_dark"):
            rel = a.get(field)
            if not rel:
                continue
            path = registry / rel
            if not path.is_file():
                errors.append(f"{aid}: {field} {rel} does not exist")
                continue
            if path.suffix == ".svg":
                errors.extend(_svg_errors(path))
            elif path.suffix != ".png":
                errors.append(f"{aid}: {rel} must be .svg or .png")
            if field == "icon":
                for size in (64, 256):
                    raster = path.with_name(f"{path.stem}-{size}.png")
                    dims = _png_size(raster) if raster.is_file() else None
                    if dims != (size, size):
                        errors.append(f"{aid}: {raster.name} must be a {size}x{size} PNG, got {dims}")

    ids = [a.get("id") for a in agents]
    profile_ids = set(ids)
    defaults = yaml.safe_load((repo_root / "config" / "agent_defaults.yaml").read_text(encoding="utf-8"))
    models = json.loads((repo_root / "registries" / "models" / "models.json").read_text(encoding="utf-8"))
    for label, other in (("config/agent_defaults.yaml", set(defaults)), ("models.json", set(models["agents"]))):
        for missing in sorted(other - profile_ids):
            errors.append(f"{missing}: in {label} but has no profile in agents.yaml")
        for extra in sorted(profile_ids - other):
            errors.append(f"{extra}: has a profile but is not in {label}")
    return errors


def main() -> int:
    repo_root = Path(__file__).resolve().parents[2]
    errors = check(repo_root / "registries" / "agents", repo_root)
    for e in errors:
        print(f"error: {e}", file=sys.stderr)
    if not errors:
        print("registries/agents: OK")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
