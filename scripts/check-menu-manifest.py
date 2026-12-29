#!/usr/bin/env python3
"""Menu manifest drift gate.

Parses the menu-visible static routes out of the three frontend snapshots and
compares them with the canonical backend manifest
(`backend/apps/admin/assets/menu_manifest.yaml`). Any added/removed/renamed
visible route, or a path/type mismatch, fails the gate with a readable diff.

Hidden auxiliary routes (`meta.hideInMenu: true`: profile / inbox / detail
pages) are deliberately excluded from both sides.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:  # CI runners may ship Python without PyYAML
    yaml = None

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "backend/apps/admin/assets/menu_manifest.yaml"
FRONTENDS = {
    "react": (
        ROOT / "frontend/admin/react/src/router/modules",
        "*.tsx",
    ),
    "vue-vben": (
        ROOT / "frontend/admin/vue-vben/src/router/routes/modules",
        "**/*.ts",
    ),
    "vue-element": (
        ROOT / "frontend/admin/vue-element/src/router/routes/modules",
        "**/*.ts",
    ),
}

# The route contract serves the analytics and workspace pages at the
# canonical top-level URLs (`/analytics`, `/workspace` — the reference menu
# seed's paths); all three frontends nest them under /dashboard and resolve
# the canonical URLs through their route-alias tables.
ROUTE_ALIASES = {
    "/dashboard/analytics": "/analytics",
    "/dashboard/workspace": "/workspace",
}


def strip_comments(text: str) -> str:
    out = []
    i = 0
    n = len(text)
    state = None
    while i < n:
        c = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if state:
            out.append(c)
            if state in ('"', "'", "`"):
                if c == "\\" and i + 1 < n:
                    out.append(nxt)
                    i += 2
                    continue
                if c == state:
                    state = None
            i += 1
            continue
        if c in ('"', "'", "`"):
            state = c
            out.append(c)
            i += 1
            continue
        if c == "/" and nxt == "/":
            j = text.find("\n", i)
            j = n if j == -1 else j
            out.append(" " * (j - i))
            i = j
            continue
        if c == "/" and nxt == "*":
            j = text.find("*/", i + 2)
            j = n if j == -1 else j + 2
            out.append("".join("\n" if ch == "\n" else " " for ch in text[i:j]))
            i = j
            continue
        out.append(c)
        i += 1
    return "".join(out)


def brace_spans(text: str):
    spans = []
    stack = []
    state = None
    i = 0
    n = len(text)
    while i < n:
        c = text[i]
        if state:
            if c == "\\" and i + 1 < n:
                i += 2
                continue
            if c == state:
                state = None
            i += 1
            continue
        if c in ('"', "'", "`"):
            state = c
            i += 1
            continue
        if c == "{":
            stack.append(i)
        elif c == "}":
            if stack:
                start = stack.pop()
                spans.append((start, i))
        i += 1
    return spans


def direct_props(text: str, start: int, end: int):
    """Top-level `key: value` properties of the object literal text[start:end]."""
    props = {}
    i = start + 1
    content_end = end
    state = None
    depth = 0
    while i < content_end:
        c = text[i]
        if state:
            if c == "\\" and i + 1 < content_end:
                i += 2
                continue
            if c == state:
                state = None
            i += 1
            continue
        if c in ('"', "'", "`"):
            state = c
            i += 1
            continue
        if c in "([{":
            depth += 1
            i += 1
            continue
        if c in ")]}":
            depth -= 1
            i += 1
            continue
        if depth == 0 and (c.isalpha() or c == "_"):
            m = re.match(r"[A-Za-z_][A-Za-z0-9_]*\s*:", text[i:content_end])
            if m:
                key = m.group(0).split(":", 1)[0].strip()
                value_start = i + len(m.group(0))
                j = value_start
                vstate = None
                vdepth = 0
                while j < content_end:
                    ch = text[j]
                    if vstate:
                        if ch == "\\" and j + 1 < content_end:
                            j += 2
                            continue
                        if ch == vstate:
                            vstate = None
                        j += 1
                        continue
                    if ch in ('"', "'", "`"):
                        vstate = ch
                        j += 1
                        continue
                    if ch in "([{":
                        vdepth += 1
                        j += 1
                        continue
                    if ch in ")]}":
                        if vdepth == 0:
                            break
                        vdepth -= 1
                        j += 1
                        continue
                    if ch == "," and vdepth == 0:
                        break
                    j += 1
                props[key] = text[value_start:j].strip()
                i = j
                continue
        i += 1
    return props


def str_value(raw: str):
    m = re.search(r"""['"]([^'"]+)['"]""", raw)
    return m.group(1) if m else None


def extract_routes(file_path: Path):
    text = strip_comments(file_path.read_text(encoding="utf-8-sig"))
    spans = brace_spans(text)
    routes = []
    for start, end in spans:
        props = direct_props(text, start, end)
        if "path" not in props:
            continue
        path = str_value(props["path"])
        if not path:
            continue
        name_raw = props.get("name")
        name = str_value(name_raw) if name_raw else None
        meta_raw = props.get("meta", "")
        hidden = re.search(r"\bhideInMenu\s*:\s*true\b", meta_raw) is not None
        routes.append(
            {
                "span": (start, end),
                "path": path,
                "name": name,
                "hidden": hidden,
            }
        )
    # nearest enclosing route object is the parent
    routes.sort(key=lambda r: (r["span"][1] - r["span"][0]))
    for index, route in enumerate(routes):
        start, end = route["span"]
        parent = None
        parent_size = None
        for other in routes:
            if other is route:
                continue
            ostart, oend = other["span"]
            if ostart < start and end < oend:
                size = oend - ostart
                if parent_size is None or size < parent_size:
                    parent = other
                    parent_size = size
        route["parent"] = parent

    result = {}

    def visit(route, parent_fp: str, depth: int):
        if route["hidden"]:
            return
        path = route["path"].strip()
        if not path:
            return
        if path.startswith("/"):
            fp = path
        elif not parent_fp or parent_fp == "/":
            fp = "/" + path
        else:
            fp = parent_fp.rstrip("/") + "/" + path
        # Nested frontend URLs resolve to the canonical contract path.
        fp = ROUTE_ALIASES.get(fp, fp)
        if route["name"]:
            route_type = "CATALOG" if depth == 0 else "MENU"
            if fp in result and result[fp] != route_type:
                raise SystemExit(
                    f"{file_path}: conflicting type for visible path {fp}"
                )
            result[fp] = route_type
        for child in routes:
            if child.get("parent") is route:
                visit(child, fp, depth + 1)

    for route in routes:
        if route.get("parent") is None:
            visit(route, "", 0)
    return result


def _scalar(value: str):
    value = value.strip()
    if value.startswith('"') and value.endswith('"'):
        return value[1:-1]
    if value.startswith("'") and value.endswith("'"):
        return value[1:-1]
    low = value.lower()
    if low == "true":
        return True
    if low == "false":
        return False
    if re.fullmatch(r"-?\d+", value):
        return int(value)
    return value


def _split_key(text: str):
    key, _, value = text.partition(":")
    return key.strip(), value.strip()


def parse_simple_yaml(text: str):
    """Minimal indentation parser for the manifest schema (fallback without PyYAML)."""
    lines = []
    for raw in text.splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        lines.append((len(raw) - len(raw.lstrip(" ")), raw.strip()))

    def parse_block(index: int, indent: int):
        if index >= len(lines):
            return None, index
        if lines[index][1].startswith("- "):
            items = []
            while (
                index < len(lines)
                and lines[index][0] == indent
                and lines[index][1].startswith("- ")
            ):
                body = lines[index][1][2:].strip()
                if re.match(r"^[A-Za-z_][A-Za-z0-9_]*:\s", body):
                    key, value = _split_key(body)
                    item = {}
                    index += 1
                    if value:
                        item[key] = _scalar(value)
                    elif index < len(lines) and lines[index][0] > indent:
                        item[key], index = parse_block(index, lines[index][0])
                    else:
                        item[key] = None
                    if index < len(lines) and lines[index][0] > indent:
                        extra, index = parse_block(index, lines[index][0])
                        if isinstance(extra, dict):
                            item.update(extra)
                    items.append(item)
                else:
                    items.append(_scalar(body))
                    index += 1
            return items, index
        mapping = {}
        while index < len(lines) and lines[index][0] == indent:
            if lines[index][1].startswith("- "):
                break
            key, value = _split_key(lines[index][1])
            index += 1
            if value:
                mapping[key] = _scalar(value)
            elif index < len(lines) and lines[index][0] > indent:
                mapping[key], index = parse_block(index, lines[index][0])
            else:
                mapping[key] = None
        return mapping, index

    doc, _ = parse_block(0, lines[0][0])
    return doc


def load_manifest():
    text = MANIFEST.read_text(encoding="utf-8")
    doc = yaml.safe_load(text) if yaml is not None else parse_simple_yaml(text)
    rows = []

    def walk(node, parent=None):
        path = node["path"]
        rows.append((path, node["type"], parent, node))
        for child in node.get("children", []) or []:
            walk(child, path)

    for node in doc["menus"]:
        walk(node)
    return {path: (menu_type, meta) for path, menu_type, _, meta in rows}


def check_title_keys(manifest_rows):
    base = ROOT / "frontend/admin/vue-vben/src/locales/langs/zh-CN"
    missing = []
    for path, (_, meta) in manifest_rows.items():
        key = meta.get("title_key")
        if not key:
            continue
        parts = key.split(".")
        if len(parts) < 3 or parts[0] not in ("menu", "page"):
            continue
        namespace, file_name, rest = parts[0], parts[1], parts[2:]
        locale_file = base / namespace / f"{file_name}.json"
        if not locale_file.exists():
            missing.append(f"{path}: {key} (missing file {locale_file.relative_to(ROOT)})")
            continue
        data = json.loads(locale_file.read_text(encoding="utf-8-sig"))
        cur = data
        for part in rest:
            if not isinstance(cur, dict) or part not in cur:
                cur = None
                break
            cur = cur[part]
        if not isinstance(cur, str):
            missing.append(f"{path}: {key}")
        elif cur != meta.get("title"):
            missing.append(
                f"{path}: title {meta.get('title')!r} != locale {key} {cur!r}"
            )
    return missing


def main() -> int:
    manifest = load_manifest()
    errors = []
    for frontend, (directory, pattern) in FRONTENDS.items():
        found = {}
        files = sorted(directory.glob(pattern))
        if not files:
            errors.append(f"{frontend}: no route modules found under {directory}")
            continue
        for file_path in files:
            found.update(extract_routes(file_path))
        missing_in_manifest = sorted(set(found) - set(manifest))
        missing_in_frontend = sorted(set(manifest) - set(found))
        type_mismatch = sorted(
            path
            for path in set(found) & set(manifest)
            if found[path] != manifest[path][0]
        )
        if missing_in_manifest:
            errors.append(
                f"{frontend}: visible routes missing from manifest: {missing_in_manifest}"
            )
        if missing_in_frontend:
            errors.append(
                f"{frontend}: manifest routes missing from frontend: {missing_in_frontend}"
            )
        if type_mismatch:
            errors.append(f"{frontend}: type mismatch: {type_mismatch}")
    title_missing = check_title_keys(manifest)
    if title_missing:
        errors.append(f"manifest title_key unresolved: {title_missing}")
    if errors:
        for error in errors:
            print(f"ERROR: {error}", file=sys.stderr)
        return 1
    print(f"menu manifest OK: {len(manifest)} visible routes match all three frontends")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
