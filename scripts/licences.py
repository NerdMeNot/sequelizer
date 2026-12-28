#!/usr/bin/env python3
"""Writes crates/sequelizer/assets/licences.txt (macOS) and licences-windows.txt
(Windows): the notices of everything the app ships there that someone else
made. It is what Help > Licences shows; each build includes its own.

The crates are the app's own dependency graph on each platform, from `cargo metadata`
(normal dependencies only: build tools and test crates don't ship). Each
crate's own licence, copying and notice files are read from its source, and
each distinct text is written once with the crates that carry it. The fonts
and icons the app bundles come first.

Run it after any dependency change; `licences_are_current` (a test in the app,
which runs it with --check) fails until you do. The Windows graph's sources
must be on this Mac: `cargo fetch --locked`.

    python3 scripts/licences.py

Standard library only.
"""

import json
import pathlib
import re
import subprocess
import sys
import textwrap

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Each platform's file, and the target whose graph it lists.
OUTPUTS = [
    (ROOT / "crates/sequelizer/assets/licences.txt", "aarch64-apple-darwin"),
    (ROOT / "crates/sequelizer/assets/licences-windows.txt", "x86_64-pc-windows-msvc"),
]
# Characters a line may take before it wraps: the window's width in JetBrains Mono.
WIDTH = 96
NOTICE = re.compile(r"^(licen[cs]e|copying|notice|copyright|unlicense)", re.I)
# A copyright line, which each crate keeps while the text around it is shared.
COPYRIGHT = re.compile(
    r"^\s*(copyright\s*(\(c\)|©|\d{4})|\(c\)\s*\d{4}|©\s*\d{4})", re.I
)
# The app's own crates: not third-party.
OURS = re.compile(r"^sequelizer(-|$)")

# Apache-2.0's terms, written once: the first full copy a crate ships.
APACHE = {}

BUNDLED = [
    (
        "Inter (font)",
        "SIL Open Font License 1.1",
        "crates/sequelizer/assets/fonts/Inter-OFL.txt",
    ),
    (
        "JetBrains Mono (font)",
        "SIL Open Font License 1.1",
        "crates/sequelizer/assets/fonts/JetBrainsMono-OFL.txt",
    ),
    (
        "Phosphor Icons (icons)",
        "MIT",
        "crates/sequelizer/assets/icons/Phosphor-MIT.txt",
    ),
    (
        "DuckDB 2.0.1, its extensions and what they are built with",
        "MIT, and as each says",
        # Written by scripts/duckdb_notices.py.
        "crates/sequelizer/assets/duckdb-licences.txt",
    ),
]


def shipped(target):
    """The packages compiled into the app for `target`, as (name, version, licence, repository, dir)."""
    asked = subprocess.run(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
         "--filter-platform", target],
        cwd=ROOT, stdout=subprocess.PIPE, text=True,
    )
    if asked.returncode:
        sys.exit(f"cargo couldn't list what {target} is built from (above): run `cargo fetch --locked`")
    meta = json.loads(asked.stdout)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(p["id"] for p in meta["packages"] if p["name"] == "sequelizer")
    seen, stack = set(), [root]
    while stack:
        here = stack.pop()
        if here in seen:
            continue
        seen.add(here)
        for dep in nodes[here]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    out = []
    for pid in seen:
        p = packages[pid]
        if OURS.match(p["name"]):
            continue
        out.append((
            p["name"], p["version"], p.get("license") or "see its files",
            p.get("repository") or "", pathlib.Path(p["manifest_path"]).parent,
        ))
    return sorted(out, key=lambda p: (p[0].lower(), p[1]))


def texts(folder):
    """A crate's licence and notice files, by name."""
    found = []
    for f in sorted(folder.iterdir()):
        if f.is_file() and NOTICE.match(f.name) and f.suffix.lower() not in (".rs", ".toml"):
            body = f.read_text(encoding="utf-8", errors="replace").strip()
            if body:
                found.append(body.replace("\r\n", "\n"))
    return found


def apache_split(text):
    """Apache-2.0's terms, laid out in many ways, as one text; the "how to
    apply" appendix (instructions, not terms) dropped; anything else a crate
    adds after the terms kept as its own text."""
    flat = " ".join(text.split()).lower()
    start = flat.find("terms and conditions for use, reproduction, and distribution")
    end = text.upper().find("END OF TERMS AND CONDITIONS")
    if "apache license" not in flat[:200] or start < 0 or end < 0:
        return [text]
    terms = APACHE.setdefault("terms", text[: end + len("END OF TERMS AND CONDITIONS")].strip())
    rest = text[end + len("END OF TERMS AND CONDITIONS"):].strip()
    parts = [terms]
    if rest and not " ".join(rest.split()).lower().startswith("appendix: how to apply"):
        parts.append(rest)
    else:
        # Copyright lines in the appendix's place are the crate's own.
        parts[0] = terms + "".join(
            "\n" + l for l in rest.split("\n") if COPYRIGHT.match(l) and "[yyyy]" not in l
        )
    return parts


def write(crates):
    """The whole file, as text, and how many distinct texts and bare crates."""
    rule = "=" * 72
    lines = [
        "Sequelizer is built with the work of others. Their notices follow:",
        "first what the app bundles, then each open-source crate compiled",
        "into it, then each licence text once, with the crates it covers.",
        "",
    ]
    for name, licence, path in BUNDLED:
        lines += [rule, f"{name}: {licence}", rule, "", (ROOT / path).read_text().strip(), ""]

    lines += [rule, f"Crates ({len(crates)})", rule, ""]
    for name, version, licence, repo, _ in crates:
        lines.append(f"{name} {version}: {licence}" + (f"  {repo}" if repo else ""))
    lines.append("")

    # One licence text, many copyright holders: MIT, Apache-2.0 and the like
    # ask that each holder's notice and the licence's text ship, so a text
    # that differs only in its copyright lines (or spacing) is written once,
    # under every crate's own lines.
    by_body, bare = {}, []
    for name, version, licence, _, folder in crates:
        found = texts(folder)
        if not found:
            bare.append(f"{name} {version} ({licence})")
        for text in (part for found_text in found for part in apache_split(found_text)):
            holders = [l.strip() for l in text.split("\n") if COPYRIGHT.match(l)]
            body = "\n".join(l for l in text.split("\n") if not COPYRIGHT.match(l)).strip()
            key = " ".join(body.split()).lower()
            entry = by_body.setdefault(key, {"body": body, "users": []})
            entry["users"].append((f"{name} {version}", holders))
    for entry in sorted(by_body.values(), key=lambda e: e["users"][0][0].lower()):
        lines += [rule, f"Used by {len(entry['users'])}:", rule, ""]
        for crate, holders in entry["users"]:
            lines.append(crate + (": " + "; ".join(holders) if holders else ""))
        lines += ["", entry["body"], ""]
    if bare:
        lines += [rule, "These crates include no licence file; their licence is as named above:", rule, ""]
        lines += bare + [""]
    # The window draws one line per row: long lines are wrapped here.
    wrapped = []
    for line in "\n".join(lines).split("\n"):
        indent = line[: len(line) - len(line.lstrip())]
        wrapped += textwrap.wrap(line, WIDTH, subsequent_indent=indent + "  ",
                                 break_on_hyphens=False) or [""]
    return "\n".join(wrapped) + "\n", len(by_body), bare


def main():
    stale = 0
    for out, target in OUTPUTS:
        # APACHE's first full copy is per file: each stands alone.
        APACHE.clear()
        crates = shipped(target)
        text, distinct, bare = write(crates)
        if "--check" in sys.argv[1:]:
            if not out.exists() or out.read_text() != text:
                print(f"{out.relative_to(ROOT)} is out of date: run python3 scripts/licences.py")
                stale += 1
            continue
        out.write_text(text)
        print(f"{out.relative_to(ROOT)}: {len(crates)} crates, {distinct} distinct texts, "
              f"{len(bare)} without a licence file, {len(text.encode()) // 1024} KB")
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
