#!/usr/bin/env python3
"""Runs inside the tests/gui image: clicks through a real update in a real window.

Started by real_update_linux.py. It starts the old program from /install, answers the
first-run question, takes the offered update, restarts, and checks the install folder.
"""
import glob
import os
import subprocess
import sys
import time

sys.path.insert(0, "/")
import drive  # noqa: E402  (the helpers: OCR, clicks, screenshots)

OUT = "/out"
PROGRAM = "/install/linecon"
results = []


def check(name, ok, why=""):
    results.append(ok)
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f": {why}" if why else ""), flush=True)
    return ok


def version():
    return subprocess.run([PROGRAM, "--version"], capture_output=True, text=True).stdout.strip()


def pids():
    out = subprocess.run(["pgrep", "-f", "^" + PROGRAM], capture_output=True, text=True).stdout.split()
    return [int(p) for p in out]


def main():
    os.makedirs(drive.HOME, exist_ok=True)
    subprocess.Popen(["Xvfb", ":99", "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    subprocess.Popen(["openbox"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    before = version()
    print(f"INFO  before: {before}", flush=True)
    app = drive.start_app(PROGRAM)
    try:
        drive.wait("Check for updates automatically", 30)
        drive.shot("first-run-question")
        drive.click("automatically", nth=-1)
        # The card button is "Check automatically"; the title line also says "automatically".
        try:
            drive.wait("is available", 15)
        except AssertionError:
            # The answer is kept for the next start; ask now, as a person would.
            drive.key("ctrl+shift+p")
            drive.typed("Check for updates")
            drive.key("Return")
            drive.wait("is available", 60)
        drive.shot("offer")
        check("the real feed offers an update", True)
        try:
            drive.click("Update", nth=0)
        except AssertionError:
            # White text on the blue button is lost when the screen is read as text. The
            # button sits just left of the "What's new" link.
            _, x, y = drive.locate("What's")
            drive.click_xy(x - 77, y)
        # Releases before the Restart now button say the update starts the next time the
        # program is opened; later ones offer the restart.
        drive.wait("Restart now|next time", 180)
        restart_button = "restart now" in drive.screen_text().lower()
        drive.shot("ready")
        check("it downloaded and verified the update", True)
        mid = version()
        check("the program on disk is already the new one before restart", mid != before, mid)
        if restart_button:
            drive.click("Restart")
        else:
            app.terminate()
            app.wait(30)
            time.sleep(1)
            app = drive.start_app(PROGRAM)
        # The restarted program is a new process, and its window shows the new version.
        end = time.time() + 60
        new = []
        while time.time() < end and not new:
            time.sleep(1)
            new = [p for p in pids() if p != app.pid] if restart_button else pids()
        drive.shot("restarted")
        check("it restarted as a new process", bool(new), str(new))
        # The restarted program removes the old file once its window is up.
        end = time.time() + 35
        while os.path.exists(PROGRAM + ".old") and time.time() < end:
            time.sleep(1)
        app = None
    except Exception as e:  # report and carry on to the folder checks
        drive.shot("FAIL")
        check("the update clicked through", False, str(e)[:400])
    after = version()
    print(f"INFO  after: {after}", flush=True)
    check("the version changed", after != before)
    left = [p for p in glob.glob("/install/*") if p != PROGRAM]
    check("nothing is left beside the program", not left, str(left))
    subprocess.run(["pkill", "-f", "^" + PROGRAM])
    sys.exit(0 if all(results) else 1)


main()
