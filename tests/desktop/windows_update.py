#!/usr/bin/env python3
"""Clicks through a real update in the real window on Windows.

Run by tests/update/self_update.py as `windows_update.py KIND INSTALL PROGRAM PIDS`, with the
local test feed in the environment. The old program is already in INSTALL, set to check for
updates at start. KIND is:

  accept  take the offer, restart when it is ready, and see a new program start
  skip    choose "Skip this version", and see the next start stay quiet about it
  later   take the offer, choose "Later", and see the old program keep running

The buttons and the offer are found by their screen reader text, not by position. Prints PASS
and FAIL lines, and exits 0 when every check passed. Every pid it starts goes in PIDS.
"""

import os
import subprocess
import sys
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pywinauto import Application  # noqa: E402

import windows_dialogs as wd  # noqa: E402
from tasklist import parse_tasklist  # noqa: E402

TITLE = "(.* - )?linecon0$"
OFFER = "is available"
results = []


def check(name, ok, why=""):
    results.append(bool(ok))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f": {why}" if why else ""), flush=True)
    return ok


def image_pids(program):
    out = subprocess.run(
        ["tasklist", "/FI", f"IMAGENAME eq {program}", "/FO", "CSV", "/NH"],
        capture_output=True,
        text=True,
    ).stdout
    return parse_tasklist(out, program)


def kill(pid):
    subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)


def feed_count():
    with urllib.request.urlopen(os.environ["LINECON_FEED_COUNT_URL"], timeout=10) as r:
        return int(r.read())


class Driver:
    def __init__(self, install, program, pids_file):
        self.exe = os.path.join(install, program)
        self.program = program
        self.pids_file = pids_file

    def record(self, pid):
        with open(self.pids_file, "a") as f:
            f.write(f"{pid}\n")

    def start(self):
        app = Application(backend="uia").start(self.exe, timeout=30, wait_for_idle=False)
        self.record(app.process)
        window = app.window(title_re=TITLE)
        window.wait("visible ready", timeout=60)
        window.set_focus()
        return app, window

    def offer(self, window, timeout=90):
        found = wd.wait_text(window, OFFER, timeout)
        if not found:
            print(f"INFO  window texts: {wd.texts(window)[:60]}", flush=True)
        return found

    def stop(self, app):
        kill(app.process)
        time.sleep(1)

    def settled(self, window, before):
        """Waits until the start-up check has asked the feed, then lets the card show."""
        end = time.time() + 60
        while time.time() < end:
            if feed_count() > before:
                time.sleep(4)
                return True
            time.sleep(0.5)
        return False

    def download(self, window):
        wd.press(window, "Update", timeout=30, shot="update-press-update.png")
        ready = wd.wait_text(window, "Restart now", 240)
        if not ready:
            print(f"INFO  window texts: {wd.texts(window)[:60]}", flush=True)
        return ready


def accept(d):
    before = image_pids(d.program)
    app, window = d.start()
    old = app.process
    check("the offer is shown in the window", d.offer(window))
    check("it downloads and shows Restart now", d.download(window))
    # The card settles into place just after its text shows, and a press that lands on the
    # old layout does nothing (the card stays, no error). Press again while it is still there.
    new = set()
    end = time.time() + 120
    for attempt in range(4):
        if attempt == 0:
            wd.press(window, "Restart now", timeout=30, shot="update-press-restart.png")
        else:
            # The pointer did nothing: try the button's own accessibility action, then the
            # keyboard, so the log says which way in works.
            button = window.child_window(title="Restart now", control_type="Button")
            try:
                if attempt == 1:
                    button.invoke()
                elif attempt == 2:
                    button.set_focus()
                    button.type_keys("{SPACE}")
                else:
                    button.set_focus()
                    button.type_keys("{ENTER}")
                print(f"INFO  attempt {attempt + 1} used {('invoke', 'space', 'enter')[attempt - 1]}", flush=True)
            except Exception as e:
                print(f"INFO  attempt {attempt + 1} could not act: {e}", flush=True)
        settle = time.time() + 15
        while time.time() < settle and not new:
            time.sleep(1)
            new = image_pids(d.program) - before - {old}
        if new or time.time() > end:
            break
        print(f"INFO  Restart now pressed {attempt + 1} time(s), nothing started", flush=True)
    if not new:
        # What the window says tells a refused restart (an error card, the unsaved-settings
        # question) from a click that never reached the button.
        try:
            print(f"INFO  window texts after Restart now: {wd.texts(window)[:60]}", flush=True)
        except Exception as e:
            print(f"INFO  window gone after Restart now: {e}", flush=True)
    check("a new program starts after Restart now", new, str(new))
    for pid in new:
        d.record(pid)
    check("the old program has exited", wait_exit(old, d.program), str(old))
    for pid in new:
        kill(pid)


def wait_exit(pid, program, seconds=60):
    end = time.time() + seconds
    while time.time() < end:
        if pid not in image_pids(program):
            return True
        time.sleep(0.5)
    return False


def skip(d):
    app, window = d.start()
    check("the offer is shown in the window", d.offer(window))
    wd.press_until(window, "Skip this version", lambda t: wd.wait_gone(window, OFFER, t), shot="update-press-skip.png")
    check("the offer goes away", wd.wait_gone(window, OFFER, 15))
    time.sleep(2)
    d.stop(app)
    before = feed_count()
    app, window = d.start()
    check("the next start asked the feed", d.settled(window, before))
    check("the skipped version is not offered again", not wd.wait_text(window, OFFER, 3))
    d.stop(app)


def later(d):
    app, window = d.start()
    check("the offer is shown in the window", d.offer(window))
    check("it downloads and shows Restart now", d.download(window))
    print(f"INFO  before Later: started {app.process}, running {sorted(image_pids(d.program))}", flush=True)
    wd.press_until(window, "Later", lambda t: wd.wait_gone(window, "Restart now", t), shot="update-press-later.png")
    print(f"INFO  after Later: running {sorted(image_pids(d.program))}", flush=True)
    check("the ready card goes away", wd.wait_gone(window, "Restart now", 15))
    time.sleep(2)
    check("the old program keeps running", app.process in image_pids(d.program), str(app.process))
    d.stop(app)
    before = feed_count()
    app, window = d.start()
    check("the next start asked the feed", d.settled(window, before))
    check("the next start has nothing left to offer", not wd.wait_text(window, OFFER, 3))
    d.stop(app)


def main():
    kind, install, program, pids_file = sys.argv[1:5]
    d = Driver(install, program, pids_file)
    try:
        {"accept": accept, "skip": skip, "later": later}[kind](d)
    except Exception as e:
        # Whether the program is still running and what windows the desktop has tells a closed
        # or crashed program from one whose window changed its title.
        try:
            from pywinauto import Desktop
            titles = [w.window_text() for w in Desktop(backend="uia").windows()]
            print(f"INFO  {program} running: {sorted(image_pids(program))}; windows: {titles[:30]}", flush=True)
        except Exception as e2:
            print(f"INFO  could not list windows: {e2}", flush=True)
        wd.screenshot(f"update-{kind}-failed.png")
        check(f"the {kind} case ran", False, f"{type(e).__name__}: {e}"[:500])
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
