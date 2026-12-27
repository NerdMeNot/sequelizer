"""Puts the folders OpenSSL and libpq were built in out of reach.

    python3 -I scripts/duckdb_paths.py target/duckdb/arm64/libduckdb_static.a

They, and libxml2, remember where they were built, and look there for modules,
settings and translations. On another Mac that folder doesn't exist, and where it is one
anybody may make (/tmp), whoever makes it decides what is loaded. They look
under /var/empty instead, which is the system's and stays empty. Every name
keeps its length, so nothing in the file moves. scripts/duckdb.sh runs it on
what it builds; running it again changes nothing.
"""

import re
import sys

NOWHERE = b"/var/empty"
# A path in somebody's folder or a temporary one, but for its last name: a
# source file's is what an error of DuckDB's says.
BUILT_IN = re.compile(rb"/(?:Users|home|private/tmp|private/var/folders|var/folders)/[^\0\"\s]*(?=/[^/\0\"\s]*)")


def out_of_reach(data: bytes) -> tuple[bytes, int]:
    # Many slashes in a row are one, so they fill the name up to its length.
    return BUILT_IN.subn(lambda found: NOWHERE.ljust(len(found[0]), b"/"), data)


if __name__ == "__main__":
    path = sys.argv[1]
    with open(path, "rb") as file:
        before = file.read()
    after, many = out_of_reach(before)
    if len(after) != len(before):
        sys.exit("the file would change its length")
    if many:
        with open(path, "wb") as file:
            file.write(after)
    print(f"{many} built-in paths put out of reach")
