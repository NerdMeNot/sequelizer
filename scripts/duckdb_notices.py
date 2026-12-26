#!/usr/bin/env python3
"""Writes crates/sequelizer/assets/duckdb-licences.txt: the notices of DuckDB,
its extensions and the libraries scripts/duckdb.sh builds into the app. Run it
after that script when a pinned commit changes, then scripts/licences.py.

    python3 -I scripts/duckdb_notices.py [target/duckdb/src]
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/sequelizer/assets/duckdb-licences.txt"
# Sources there that aren't built in: test data and the test runner.
NOT_BUILT = {"catch", "imdb"}


def notices(src):
    """(name, file) of everything built in."""
    yield "DuckDB", src / "duckdb/LICENSE"
    for name, folder in [("ducklake", "ducklake"), ("postgres_scanner", "postgres"),
                         ("httpfs", "httpfs"), ("sqlite_scanner", "sqlite"),
                         ("azure", "azure")]:
        yield f"DuckDB's {name} extension", src / folder / "LICENSE"
    for folder in sorted((src / "duckdb/third_party").iterdir()):
        if folder.is_dir() and folder.name not in NOT_BUILT:
            found = sorted(folder.rglob("LICENSE*"))
            if not found:
                sys.exit(f"{folder} has no licence file")
            yield f"{folder.name} (in DuckDB)", found[0]
    libraries = next(src.glob("installed/*-osx-sequelizer/share"))
    for notice in sorted(libraries.glob("*/copyright")):
        yield notice.parent.name, notice


def main():
    src = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target/duckdb/src"
    by_text = {}
    for name, path in notices(src):
        text = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        by_text.setdefault(re.sub(r"\s+", " ", text), (text, []))[1].append(name)
    parts = [f"{', '.join(names)}:\n\n{text}" for text, names in by_text.values()]
    parts.append("SQLite (in sqlite_scanner) is in the public domain: https://sqlite.org/copyright.html")
    OUT.write_text(("\n\n" + "-" * 72 + "\n\n").join(parts) + "\n")
    print(f"{OUT.relative_to(ROOT)}: {len(by_text)} texts, {OUT.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
