"""Presses real keys in the real window on macOS, and checks the bytes a device receives.

The macOS twin of windows_keys.py: the device is a small TCP server here, reached as a raw
session. Keys go through System Events, so the shell running this needs Accessibility access,
which GitHub's macOS runners grant. Steps, exit codes and settings are in steps.py.

Usage: python3 mac_keys.py path/to/linecon [screenshot.png]
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

import steps as steps_module
from fake_device import FakeDevice
from steps import Unusable

# Key codes for keys System Events cannot type as text.
TAB, RETURN, DELETE, FORWARD_DELETE, ESCAPE, UP = 48, 36, 51, 117, 53, 126

# Where a copy that is not portable would keep its settings. A run must not create it.
USER_SETTINGS = os.path.expanduser("~/Library/Application Support/linecon")

run = {}


def events(script):
    done = subprocess.run(
        ["osascript", "-e", f'tell application "System Events" to {script}'],
        capture_output=True, text=True,
    )
    if done.returncode != 0:
        if "assistive" in done.stderr or "-1719" in done.stderr or "-25211" in done.stderr:
            raise Unusable("this shell has no Accessibility access, so it cannot press keys")
        raise RuntimeError(f"System Events refused {script!r}: {done.stderr.strip()}")


def typed(text):
    events(f'keystroke "{text}"')


def code(number, using=None):
    events(f"key code {number}" + (f" using {using}" if using else ""))


def chord(letter, using):
    events(f'keystroke "{letter}" using {using}')


def run_once(binary, steps):
    if sys.platform != "darwin":
        raise Unusable("this check needs macOS")
    home = tempfile.mkdtemp(prefix="linecon-keys-")
    exe = os.path.join(home, "linecon")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()
    run.update(home=home, settings_before=os.path.exists(USER_SETTINGS))

    device = FakeDevice()
    app = subprocess.Popen([exe])

    def keys(name, press, wanted):
        got = device.sent(press, wanted)
        steps.check(name, got == wanted, f"device gets {wanted!r}", f"it got {got!r}")

    try:
        time.sleep(8)
        steps.check("the window opens", app.poll() is None, "the program running", f"it exited with {app.returncode}")
        events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
        time.sleep(1)
        chord("k", "command down")
        time.sleep(1)
        typed(f"raw://127.0.0.1:{device.port}")
        time.sleep(0.5)
        code(RETURN)
        connected = device.connected.wait(20)
        steps.check("the raw session connects", connected, "a connection within 20 s", "none")
        time.sleep(2)
        keys("plain typing", lambda: typed("show clock"), b"show clock")
        keys("Return", lambda: code(RETURN), b"\r")
        keys("Delete is Backspace", lambda: code(DELETE), b"\x7f")
        keys("Control+C interrupts the device", lambda: chord("c", "control down"), b"\x03")
        keys("arrow up", lambda: code(UP), b"\x1b[A")
        keys("forward delete", lambda: code(FORWARD_DELETE), b"\x1b[3~")
        keys("Command+C copies and sends nothing", lambda: chord("c", "command down"), b"")
        keys("Command+K opens the finder, not the device", lambda: chord("k", "command down"), b"")
        keys("Escape closes the finder", lambda: code(ESCAPE), b"")
        subprocess.run(["pbcopy"], input=b"pasted-line", check=True)
        keys("Command+V pastes", lambda: chord("v", "command down"), b"pasted-line")
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
        chord("w", "command down")
        # A connected session asks first, and Return takes Cancel: Shift+Tab reaches Close.
        time.sleep(1)
        code(TAB, "shift down")
        time.sleep(0.5)
        code(RETURN)
        steps.check("Command+W closes the session", device.closed.wait(10), "the connection closed", "still open")
    finally:
        app.kill()
        app.wait(10)
        shutil.rmtree(home, ignore_errors=True)


def leftovers():
    left = []
    if os.path.exists(run["home"]):
        left.append(f"the portable copy at {run['home']}")
    if os.path.exists(USER_SETTINGS) and not run["settings_before"]:
        left.append(f"settings at {USER_SETTINGS}")
    found = subprocess.run(["pgrep", "-f", run["home"]], capture_output=True, text=True).stdout.split()
    if found:
        left.append(f"processes {', '.join(found)}")
    return left


if __name__ == "__main__":
    sys.exit(steps_module.main(run_once, leftovers))
