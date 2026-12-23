"""Tests for the code-agent icon/profile checker (scripts/agents/check_icons.py)."""

from __future__ import annotations

import shutil
import struct
import zlib
from pathlib import Path

import yaml

from . import check_icons

REPO_ROOT = Path(__file__).resolve().parents[2]
REGISTRY = REPO_ROOT / "registries" / "agents"


def _png(path: Path, w: int, h: int) -> None:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    raw = b"".join(b"\x00" + b"\x00" * (w * 4) for _ in range(h))
    path.write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
    )


def _copy(tmp_path: Path) -> Path:
    reg = tmp_path / "registries" / "agents"
    shutil.copytree(REGISTRY, reg)
    for rel in ["config/agent_defaults.yaml", "registries/models/models.json"]:
        (tmp_path / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO_ROOT / rel, tmp_path / rel)
    return reg


def _set_svg(reg: Path, body: str) -> None:
    (reg / "icons" / "claude.svg").write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{body}</svg>'
    )


def _edit_profiles(reg: Path, fn) -> None:
    data = yaml.safe_load((reg / "agents.yaml").read_text())
    fn(data["agents"])
    (reg / "agents.yaml").write_text(yaml.safe_dump(data, allow_unicode=True))


def test_repo_registry_passes():
    assert check_icons.check(REGISTRY, REPO_ROOT) == []


def test_rejects_script_tag(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, "<script>alert(1)</script>")
    assert any("script" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_event_handler(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<path onload="x" d="M0 0"/>')
    assert any("handler" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_external_href(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<path href="https://x/y.svg#a" d="M0 0"/>')
    assert any("external" in e for e in check_icons.check(reg, tmp_path))


def test_allows_fragment_href(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(
        reg,
        '<defs><linearGradient id="a"><stop offset="0"/></linearGradient>'
        '<clipPath id="c"><rect width="1" height="1"/></clipPath></defs>'
        '<path d="M0 0" fill="url(#a)" clip-path="url(#c)"/>',
    )
    assert check_icons.check(reg, tmp_path) == []


def test_rejects_foreign_object(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, "<foreignObject><div/></foreignObject>")
    assert any("foreignObject" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_css_import(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, "<style>@import 'https://x/a.css';</style>")
    assert any("import" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_external_css_url(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<rect style="fill: url(https://x/p.svg)"/>')
    assert any("external" in e for e in check_icons.check(reg, tmp_path))


def test_ids_match_agent_defaults(tmp_path):
    reg = _copy(tmp_path)
    _edit_profiles(reg, lambda agents: agents.pop())  # drop oh-my-claude
    errors = check_icons.check(reg, tmp_path)
    assert any("oh-my-claude" in e and "agent_defaults" in e for e in errors)


def test_ids_match_models_json(tmp_path):
    reg = _copy(tmp_path)
    _edit_profiles(reg, lambda agents: agents.pop())
    errors = check_icons.check(reg, tmp_path)
    assert any("oh-my-claude" in e and "models.json" in e for e in errors)


def test_png_sizes(tmp_path):
    reg = _copy(tmp_path)
    _png(reg / "icons" / "claude-64.png", 63, 64)
    assert any("claude-64.png" in e and "64x64" in e for e in check_icons.check(reg, tmp_path))


def test_missing_icon(tmp_path):
    reg = _copy(tmp_path)
    (reg / "icons" / "goose.svg").unlink()
    assert any("goose.svg" in e for e in check_icons.check(reg, tmp_path))


def test_duplicate_glyph(tmp_path):
    reg = _copy(tmp_path)

    def dup(agents):
        agents[1]["glyph"] = agents[0]["glyph"]

    _edit_profiles(reg, dup)
    assert any("glyph" in e for e in check_icons.check(reg, tmp_path))


def test_bad_color(tmp_path):
    reg = _copy(tmp_path)

    def bad(agents):
        agents[0]["color"] = "orange"

    _edit_profiles(reg, bad)
    assert any("color" in e for e in check_icons.check(reg, tmp_path))


def _set_raw(reg: Path, text: str) -> None:
    (reg / "icons" / "claude.svg").write_text(text)


def test_rejects_xml_stylesheet_pi(tmp_path):
    reg = _copy(tmp_path)
    _set_raw(
        reg,
        '<?xml-stylesheet href="https://evil.example/x.css"?>'
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M0 0"/></svg>',
    )
    assert any("processing instruction" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_doctype_entity(tmp_path):
    reg = _copy(tmp_path)
    _set_raw(
        reg,
        '<!DOCTYPE svg [<!ENTITY x "y">]>'
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M0 0"/></svg>',
    )
    assert any("DOCTYPE" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_animate_href(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<a><animate attributeName="href" values="javascript:alert(1)"/></a>')
    assert any("not allowed" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_set_element(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<set attributeName="href" to="https://evil.example/a"/>')
    assert any("<set>" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_css_escapes(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<style>@\\69mport "x"; rect{fill:u\\72l(https://e/x)}</style>')
    assert any("escape" in e for e in check_icons.check(reg, tmp_path))


def test_rejects_css_escape_in_style_attribute(tmp_path):
    reg = _copy(tmp_path)
    _set_svg(reg, '<rect style="fill:u\\72l(https://e/x)"/>')
    assert any("escape" in e for e in check_icons.check(reg, tmp_path))
