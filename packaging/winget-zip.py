#!/usr/bin/env python3
"""Puts the two Windows programs in one zip, for package managers, and checks it.

usage: winget-zip.py [--check-only] <dist> <target-name>

The zip holds linecon-<target>.exe and linecon-<target>-cli.exe at its top level and nothing
else, each the same bytes as the bare file beside it. Exits 1 when it does not.
"""

import sys
import zipfile
from pathlib import Path


def check(archive, programs):
    with zipfile.ZipFile(archive) as z:
        names = sorted(z.namelist())
        if names != sorted(p.name for p in programs):
            sys.exit(f"{archive.name} holds {names}, not just the two programs")
        for program in programs:
            if z.read(program.name) != program.read_bytes():
                sys.exit(f"{program.name} in {archive.name} differs from the bare file")


def main():
    args = sys.argv[1:]
    check_only = args[:1] == ["--check-only"]
    if check_only:
        args = args[1:]
    if len(args) != 2:
        sys.exit(__doc__)
    dist, target = Path(args[0]), args[1]
    programs = [dist / f"linecon-{target}.exe", dist / f"linecon-{target}-cli.exe"]
    archive = dist / f"linecon-{target}.zip"
    if not check_only:
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for program in programs:
                z.write(program, program.name)
    check(archive, programs)


if __name__ == "__main__":
    main()
