#!/usr/bin/env python3
"""Clicks through a real update in the real window on macOS.

The macOS twin of windows_update.py, run the same way by tests/update/self_update.py:
`mac_update.py KIND INSTALL PROGRAM PIDS`, with the local test feed in the environment. The
old program (the plain test binary, not the app bundle) is already in INSTALL, set to check
for updates at start. KIND is:

  accept  take the offer, restart when it is ready, and see a new program start
  skip    choose "Skip this version", and see the next start stay quiet about it
  later   take the offer, choose "Later", and see the old program keep running

The window is read through System Events, so the shell needs Accessibility access (GitHub's
macOS runners grant it). Buttons and the offer are found by their screen reader text. Prints
PASS and FAIL lines, and exits 0 when every check passed. Every pid it starts goes in PIDS.

Needs: pip install pyobjc-framework-Quartz
"""

import os
import signal
import subprocess
import sys
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from mac_dialogs import Window  # noqa: E402
from psparse import parse_ps  # noqa: E402

OFFER = "is available"
results = []


def check(name, ok, why=""):
    results.append(bool(ok))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f": {why}" if why else ""), flush=True)
    return ok


def running(path):
    out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
    return parse_ps(out, path)


def kill(pid):
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def wait_exit(pid, path, timeout=60):
    end = time.time() + timeout
    while time.time() < end:
        if pid not in running(path):
            return True
        time.sleep(0.5)
    return False


def feed_count():
    with urllib.request.urlopen(os.environ["LINECON_FEED_COUNT_URL"], timeout=10) as r:
        return int(r.read())


def button_gone(window, title, timeout):
    end = time.time() + timeout
    while time.time() < end:
        if not any(r == "AXButton" and title in t for r, t, _ in window.elements()):
            return True
        time.sleep(0.5)
    return False


PRESS = """
tell application "System Events"
  tell (first process whose unix id is %d)
    set found to (first UI element of (entire contents of window 1) whose role is "AXButton" and name is "%s")
    perform action "AXPress" of found
  end tell
end tell
"""


def press_until(window, pid, title, done, settle=8):
    """Presses the button through its own accessibility action, then with the mouse, and
    stops at the first way in after which `done(seconds)` holds. The INFO lines say which."""
    end = time.time() + 30
    while time.time() < end:
        if any(r == "AXButton" and title in t for r, t, _ in window.elements()):
            break
        time.sleep(0.5)
    else:
        raise RuntimeError(f"button {title!r} never showed: {window.texts()[:40]}")
    # A card settles into place after it shows, and its buttons move. Let it hold still.
    time.sleep(0.7)
    for way in ("action", "mouse"):
        if way == "action":
            done_ = subprocess.run(["osascript", "-e", PRESS % (pid, title)], capture_output=True, text=True)
            if done_.returncode != 0:
                print(f"INFO  {title!r}: could not press by action: {done_.stderr.strip()[:200]}", flush=True)
                continue
        else:
            left = window.press(title, timeout=10)
            if left is not None:
                print(f"INFO  {title!r}: no button to click, saw {left}", flush=True)
                continue
        if done(settle):
            print(f"INFO  {title!r}: {way} worked", flush=True)
            return
        print(f"INFO  {title!r}: {way} did nothing", flush=True)


class Driver:
    def __init__(self, install, program, pids_file):
        self.path = os.path.join(install, program)
        self.pids_file = pids_file

    def record(self, pid):
        with open(self.pids_file, "a") as f:
            f.write(f"{pid}\n")

    def start(self):
        app = subprocess.Popen([self.path], cwd=os.path.dirname(self.path))
        self.record(app.pid)
        events_frontmost(app.pid)
        return app, Window(app.pid)

    def offer(self, window, timeout=90):
        found = window.wait_text(OFFER, timeout)
        if not found:
            print(f"INFO  window texts: {window.texts()[:60]}", flush=True)
        return bool(found)

    def stop(self, app):
        kill(app.pid)
        app.wait()
        time.sleep(1)

    def settled(self, before):
        """Waits until the start-up check has asked the feed, then lets the card show."""
        end = time.time() + 60
        while time.time() < end:
            if feed_count() > before:
                time.sleep(4)
                return True
            time.sleep(0.5)
        return False

    def download(self, window, app):
        press_until(window, app.pid, "Update", lambda t: button_gone(window, "Update", t))
        ready = bool(window.wait_text("Restart now", 240))
        if not ready:
            print(f"INFO  window texts: {window.texts()[:60]}", flush=True)
        return ready


def events_frontmost(pid):
    # The window may need a moment to exist, and a failure here only costs the focus.
    time.sleep(3)
    subprocess.run(
        ["osascript", "-e",
         f'tell application "System Events" to set frontmost of (first process whose unix id is {pid}) to true'],
        capture_output=True,
    )


def accept(d):
    app, window = d.start()
    old = app.pid
    check("the offer is shown in the window", d.offer(window))
    check("it downloads and shows Restart now", d.download(window, app))
    new = set()

    def started(seconds):
        end = time.time() + seconds
        while time.time() < end:
            new.update(running(d.path) - {old})
            if new:
                return True
            time.sleep(1)
        return False

    press_until(window, old, "Restart now", started, settle=15)
    check("a new program starts after Restart now", new, str(new))
    for pid in new:
        d.record(pid)
    check("the old program has exited", wait_exit(old, d.path), str(old))
    app.wait()
    # The restarted program removes the old file once its window is up; stopping it sooner
    # would leave the file behind for no reason the update is to blame for.
    leftover = d.path + ".old"
    end = time.time() + 30
    while os.path.exists(leftover) and time.time() < end:
        time.sleep(0.5)
    check("the restarted program removes the old file", not os.path.exists(leftover), leftover)
    for pid in new:
        kill(pid)


def skip(d):
    app, window = d.start()
    check("the offer is shown in the window", d.offer(window))
    press_until(window, app.pid, "Skip this version", lambda t: window.wait_gone(OFFER, t))
    check("the offer goes away", window.wait_gone(OFFER, 15))
    time.sleep(2)
    d.stop(app)
    before = feed_count()
    app, window = d.start()
    check("the next start asked the feed", d.settled(before))
    check("the skipped version is not offered again", not window.wait_text(OFFER, 3))
    d.stop(app)


def later(d):
    app, window = d.start()
    check("the offer is shown in the window", d.offer(window))
    check("it downloads and shows Restart now", d.download(window, app))
    print(f"INFO  before Later: started {app.pid}, running {sorted(running(d.path))}", flush=True)
    press_until(window, app.pid, "Later", lambda t: window.wait_gone("Restart now", t))
    print(f"INFO  after Later: running {sorted(running(d.path))}", flush=True)
    check("the ready card goes away", window.wait_gone("Restart now", 15))
    time.sleep(2)
    check("the old program keeps running", app.pid in running(d.path), str(app.pid))
    d.stop(app)
    before = feed_count()
    app, window = d.start()
    check("the next start asked the feed", d.settled(before))
    check("the next start has nothing left to offer", not window.wait_text(OFFER, 3))
    d.stop(app)


def main():
    kind, install, program, pids_file = sys.argv[1:5]
    d = Driver(install, program, pids_file)
    try:
        {"accept": accept, "skip": skip, "later": later}[kind](d)
    except Exception as e:
        print(f"INFO  {program} running: {sorted(running(d.path))}", flush=True)
        try:
            subprocess.run(["screencapture", "-x", f"update-{kind}-failed.png"], timeout=20)
        except Exception:
            pass
        check(f"the {kind} case ran", False, f"{type(e).__name__}: {e}"[:500])
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
