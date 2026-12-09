#!/usr/bin/env python3
"""Runs inside the tests/gui image for window_linux.py: accept, skip or later, by OCR."""
import os
import subprocess
import sys
import time
import urllib.request

sys.path.insert(0, "/")
import drive  # noqa: E402

KIND, PROGRAM = sys.argv[1], sys.argv[2]
results = []


UPDATE_LEFT_OF_WHATS_NEW = 55
RESTART_LEFT_OF_LATER = 81


def check(name, ok, why=""):
    results.append(bool(ok))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f": {why}" if why else ""), flush=True)
    return ok


def pids():
    out = subprocess.run(["pgrep", "-f", "^" + PROGRAM], capture_output=True, text=True).stdout.split()
    return {int(p) for p in out}


def count():
    return int(urllib.request.urlopen(os.environ["LINECON_FEED_COUNT_URL"], timeout=10).read())


def offer():
    try:
        drive.wait("is available", 90)
        return True
    except AssertionError:
        return False


def click_update():
    """The Update button is light text on a coloured fill, which the OCR often misses, so
    fall back to the button that sits just left of "What's new"."""
    try:
        drive.click("Update", nth=0, timeout=4)
    except AssertionError:
        drive.shot("update-fallback")
        _, x, y = drive.locate("What", nth=0)
        drive.click_xy(x - UPDATE_LEFT_OF_WHATS_NEW, y)


def click_restart():
    """Restart now is light text on a fill too, so click just left of Later."""
    try:
        drive.click("Restart", nth=0, timeout=3)
    except AssertionError:
        drive.shot("restart-fallback")
        _, x, y = drive.locate("Later", nth=-1)
        drive.click_xy(x - RESTART_LEFT_OF_LATER, y)


def download():
    click_update()
    try:
        drive.wait("is ready", 240)
        return True
    except AssertionError:
        return False


def restart_quiet():
    """Stops the program, starts it again, and reports whether it offered anything."""
    subprocess.run(["pkill", "-f", "^" + PROGRAM])
    time.sleep(2)
    before = count()
    drive.start_app(PROGRAM)
    end = time.time() + 60
    while time.time() < end and count() <= before:
        time.sleep(0.5)
    check("the next start asked the feed", count() > before)
    time.sleep(4)
    try:
        drive.wait("is available", 3)
        return False
    except AssertionError:
        return True


def main():
    os.makedirs(drive.HOME, exist_ok=True)
    subprocess.Popen(["Xvfb", ":99", "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    subprocess.Popen(["openbox"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    try:
        app = drive.start_app(PROGRAM)
        check("the offer is shown in the window", offer())
        drive.shot(f"{KIND}-offer")
        if KIND == "skip":
            drive.click("Skip", nth=0)
            time.sleep(2)
            check("the skipped version is not offered again", restart_quiet())
        else:
            check("it downloads and shows the ready card", download())
            drive.shot(f"{KIND}-ready")
            if KIND == "accept":
                click_restart()
                end = time.time() + 90
                new = set()
                while time.time() < end and not new:
                    time.sleep(1)
                    new = pids() - {app.pid}
                check("a new program starts after Restart now", new, str(new))
            else:
                drive.click("Later")
                time.sleep(2)
                check("the old program keeps running", app.pid in pids(), str(app.pid))
                check("the next start has nothing left to offer", restart_quiet())
    except Exception as e:
        drive.shot(f"{KIND}-FAIL")
        check(f"the {KIND} case ran", False, str(e)[:400])
    subprocess.run(["pkill", "-f", "^" + PROGRAM])
    return 0 if all(results) else 1


sys.exit(main())
