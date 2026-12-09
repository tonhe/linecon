#!/usr/bin/env python3
"""A real update of the released Linux program, taken from the real GitHub release.

usage: real_update_linux.py OLD_TAG [NEW_TAG] [out folder]

Downloads OLD_TAG's linux-x64 program into a scratch folder, runs it in the tests/gui
desktop container (memory capped, own empty home, no owner data), takes the update the
real feed offers through the real window, and compares the program it ends with to the
NEW_TAG release file (default: the latest release). Nothing is published or changed on
GitHub. The program swaps only itself, so the scratch folder is thrown away.
"""
import hashlib
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
GUI = HERE.parent / "gui"
REPO = "tonhe/linecon"


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def fetch(tag, folder):
    folder.mkdir(parents=True)
    subprocess.run(["gh", "release", "download", tag, "--repo", REPO, "-p", "linecon-linux-x64.tar.gz",
                    "-D", str(folder)], check=True)
    with tarfile.open(folder / "linecon-linux-x64.tar.gz") as t:
        t.extract("linecon", folder, filter="data")
    return folder / "linecon"


def main():
    old_tag = sys.argv[1]
    new_tag = sys.argv[2] if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory(prefix="real-update-") as tmp:
        tmp = Path(tmp)
        out = Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else tmp / "out"
        out.mkdir(parents=True, exist_ok=True)
        if new_tag is None:
            new_tag = subprocess.run(["gh", "release", "list", "--repo", REPO, "--limit", "1", "--json", "tagName",
                                      "--jq", ".[0].tagName"], capture_output=True, text=True, check=True).stdout.strip()
        expect = sha(fetch(new_tag, tmp / "new"))
        install = tmp / "install"
        install.mkdir()
        program = fetch(old_tag, tmp / "old")
        (install / "linecon").write_bytes(program.read_bytes())
        (install / "linecon").chmod(0o755)
        subprocess.run(["docker", "build", "-q", "-t", "linecon-gui", str(GUI)], check=True, stdout=subprocess.DEVNULL)
        code = subprocess.run([
            "docker", "run", "--rm", "--network", "host", "--memory", "8g",
            "-v", f"{install}:/install", "-v", f"{out}:/out",
            "-v", f"{GUI / 'drive.py'}:/drive.py:ro", "-v", f"{HERE / 'real_update_drive.py'}:/run.py:ro",
            "linecon-gui", "python3", "/run.py"]).returncode
        got = sha(install / "linecon") if (install / "linecon").exists() else "missing"
        same = got == expect
        print(f"{'PASS' if same else 'FAIL'}  the program on disk is byte for byte the {new_tag} release file")
        print(f"real update {old_tag} -> {new_tag} linux-x64: {'ok' if code == 0 and same else 'FAILED'}; screenshots in {out}")
        sys.exit(0 if code == 0 and same else 1)


main()
