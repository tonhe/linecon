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
from mac_app import RETURN, USER_SETTINGS, chord, code, connect, diagnose, run, start, typed
from steps import Unusable

# Key codes for keys System Events cannot type as text.
TAB, DELETE, FORWARD_DELETE, ESCAPE, UP = 48, 51, 117, 53, 126


def run_once(binary, steps):
    if sys.platform != "darwin":
        raise Unusable("this check needs macOS")
    home = tempfile.mkdtemp(prefix="linecon-keys-")
    exe = os.path.join(home, "linecon")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()
    run.update(home=home, settings_before=os.path.exists(USER_SETTINGS))

    device = FakeDevice()
    app = None

    def keys(name, press, wanted):
        got = device.sent(press, wanted)
        steps.check(name, got == wanted, f"device gets {wanted!r}", f"it got {got!r}")

    try:
        app = start(exe, steps)
        connect(f"raw://127.0.0.1:{device.port}", steps)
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
    except Exception:
        if app:
            diagnose(app, steps)
        raise
    finally:
        if app:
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
