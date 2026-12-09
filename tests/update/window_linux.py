#!/usr/bin/env python3
"""The Linux stand-in for the Windows window driver, for rehearsing tests/update/self_update.py.

Run as `window_linux.py KIND INSTALL PROGRAM PIDS`, like windows_update.py. It runs the
tests/gui image (a virtual screen, read by OCR) with the install folder mounted, and clicks
the same cards. Needs docker. Screenshots are kept next to the install folder in `shots/`.

  python3 tests/update/self_update.py --case window-accept --window-driver tests/update/window_linux.py
"""

import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
GUI = HERE.parent / "gui"


def main():
    kind, install, program, pids = sys.argv[1:5]
    install = Path(install)
    shots = install.parent / "shots"
    shots.mkdir(exist_ok=True)
    subprocess.run(["docker", "build", "-q", "-t", "linecon-gui", str(GUI)], check=True, stdout=subprocess.DEVNULL)
    env = []
    for name in ("LINECON_TEST_UPDATE_FEED", "LINECON_TEST_UPDATE_KEY", "LINECON_FEED_COUNT_URL"):
        env += ["-e", f"{name}={os.environ[name]}"]
    code = subprocess.run(
        [
            "docker", "run", "--rm", "--network", "host", "--memory", "8g", *env,
            "-v", f"{install}:/install", "-v", f"{shots}:/out",
            "-v", f"{GUI / 'drive.py'}:/drive.py:ro",
            "-v", f"{HERE / 'window_linux_drive.py'}:/run.py:ro",
            "linecon-gui", "python3", "/run.py", kind, f"/install/{program}",
        ]
    ).returncode
    return code


if __name__ == "__main__":
    sys.exit(main())
