"""Real dialog, pointer and clipboard checks in the real window on macOS.

The macOS twin of windows_dialogs.py. Keys go through System Events, and the window's
accessibility tree is read through System Events too, so the shell running this needs
Accessibility access (GitHub's macOS runners grant it). The pointer is driven with Quartz
events. Results are judged by exact clipboard contents, screen reader names and the server's
own log of logins. The terminal cell grid is found by comparing screenshots.

The password prompt needs a real login, so a throwaway local account is made with
sysadminctl, and sshd runs under sudo for the run. Both are removed on exit.

Usage: python3 mac_dialogs.py path/to/linecon [screenshot.png]
Needs: pip install pillow pyobjc-framework-Quartz
"""
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time

import Quartz
from PIL import Image, ImageChops

from fake_device import FakeDevice
import local_sshd

SENTINEL = "stale-clipboard-value"
BLOCK = ["alpha beta gamma", "delta epsilon"]
RETURN, ESCAPE = 36, 53

DUMP = """
on describeElement(e)
  set r to ""
  set n to ""
  set d to ""
  set v to ""
  set g to ""
  tell application "System Events"
    try
      set r to (role of e) as text
    end try
    try
      set n to (name of e) as text
    end try
    try
      set d to (description of e) as text
    end try
    try
      set v to (value of e) as text
    end try
    try
      set p to position of e
      set s to size of e
      set g to ((item 1 of p) as text) & "," & ((item 2 of p) as text) & "," & ((item 1 of s) as text) & "," & ((item 2 of s) as text)
    end try
  end tell
  return r & tab & n & tab & d & tab & v & tab & g & linefeed
end describeElement

on walk(e, depth)
  set out to ""
  if depth > 12 then return out
  tell application "System Events"
    try
      set kids to UI elements of e
    on error
      set kids to {}
    end try
  end tell
  repeat with k in kids
    set out to out & my describeElement(k) & my walk(k, depth + 1)
  end repeat
  return out
end walk

tell application "System Events"
  set w to window 1 of (first process whose unix id is %d)
end tell
return walk(w, 0)
"""

FRAME = """
tell application "System Events"
  tell (first process whose unix id is %d)
    set p to position of window 1
    set s to size of window 1
    return ((item 1 of p) as text) & "," & ((item 2 of p) as text) & "," & ((item 1 of s) as text) & "," & ((item 2 of s) as text)
  end tell
end tell
"""


def events(script):
    subprocess.run(["osascript", "-e", f'tell application "System Events" to {script}'], check=True)


def typed(text):
    events(f'keystroke "{text}"')


def code(number, using=None):
    events(f"key code {number}" + (f" using {using}" if using else ""))


def chord(letter, using):
    events(f'keystroke "{letter}" using {using}')


def set_clipboard(text):
    subprocess.run(["pbcopy"], input=text.encode(), check=True)


def get_clipboard():
    return subprocess.run(["pbpaste"], capture_output=True).stdout.decode(errors="replace").rstrip("\r\n")


def wait_clipboard_change(timeout=10.0):
    """Reads the clipboard once it no longer holds SENTINEL, or when the time runs out.

    The copy happens in the app after the click, so on a slow machine it can land after a
    fixed sleep. Waiting is not looser: the caller still compares the text exactly, and a
    copy that never happens still reads SENTINEL and fails. The delay is printed when it
    passes 2 seconds, so a slow copy shows up in the log before it turns into a failure.
    """
    start = time.monotonic()
    got = get_clipboard()
    while got == SENTINEL and time.monotonic() - start < timeout:
        time.sleep(0.25)
        got = get_clipboard()
    waited = time.monotonic() - start
    if waited > 2:
        print(f"INFO  the copy took {waited:.1f}s to reach the clipboard", flush=True)
    return got


def screenshot(path, region=None):
    cmd = ["screencapture", "-x"]
    if region:
        x, y, w, h = region
        cmd += ["-R", f"{x},{y},{w},{h}"]
    subprocess.run(cmd + [path])


def closed_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Window:
    """The app's window: its accessibility tree, and real pointer input."""

    def __init__(self, pid):
        self.pid = pid
        self.warned = False

    def elements(self):
        r = subprocess.run(["osascript", "-e", DUMP % self.pid], capture_output=True, text=True)
        found = []
        if not r.stdout.strip() and not self.warned:
            self.warned = True
            print(f"INFO  empty accessibility dump (exit {r.returncode}): {r.stderr.strip()[:300]}", flush=True)
            info = subprocess.run(
                ["osascript", "-e", 'tell application "System Events" to tell (first process whose unix id is %d) to '
                 'return {(count of windows), (name of every window), (count of UI elements), (name of every UI element)}' % self.pid],
                capture_output=True, text=True)
            print(f"INFO  window overview: {info.stdout.strip()[:300]} {info.stderr.strip()[:300]}", flush=True)
            for what in (
                "(count of UI elements of window 1), (name of every UI element of window 1)",
                "(value of attribute \"AXChildren\" of window 1)",
                "(name of every attribute of window 1)",
                "(count of UI elements of (UI element 1 of window 1))",
            ):
                probe = subprocess.run(
                    ["osascript", "-e", 'tell application "System Events" to tell (first process whose unix id is %d) to '
                     'return {%s}' % (self.pid, what)], capture_output=True, text=True)
                print(f"INFO  probe {what[:40]}: {probe.stdout.strip()[:300]} {probe.stderr.strip()[:200]}", flush=True)
        for line in r.stdout.split("\n"):
            parts = line.split("\t")
            if len(parts) < 5:
                continue
            role, name, desc, value, geo = parts[:5]
            texts = [t for t in (name, desc, value) if t and t != "missing value"]
            try:
                box = tuple(float(n) for n in geo.split(","))
            except ValueError:
                box = None
            found.append((role, texts, box))
        return found

    def texts(self):
        return [t for _, texts, _ in self.elements() for t in texts]

    def frame(self):
        out = subprocess.run(["osascript", "-e", FRAME % self.pid], capture_output=True, text=True).stdout
        return tuple(float(n) for n in out.strip().split(","))

    def wait_text(self, needle, timeout=20):
        end = time.time() + timeout
        while time.time() < end:
            hits = [t for t in self.texts() if needle.lower() in t.lower()]
            if hits:
                return hits
            time.sleep(0.5)
        return []

    def wait_gone(self, needle, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            if not [t for t in self.texts() if needle.lower() in t.lower()]:
                return True
            time.sleep(0.5)
        return False

    def press(self, title, timeout=20):
        """Waits for the button, then clicks its middle with a real mouse click."""
        end = time.time() + timeout
        seen = []
        while time.time() < end:
            seen = self.elements()
            for role, texts, box in seen:
                if role == "AXButton" and title in texts and box and box[2] > 0:
                    click(box[0] + box[2] / 2, box[1] + box[3] / 2)
                    return
            time.sleep(0.5)
        print(f"INFO  no button {title!r} after {timeout}s; elements: {[(r, t) for r, t, _ in seen if t][:80]}", flush=True)
        screenshot(f"press-{title.replace(' ', '-')}-failed.png")
        raise RuntimeError(f"button {title!r} never became available")


def post(kind, x, y, clicks=1):
    ev = Quartz.CGEventCreateMouseEvent(None, kind, (x, y), Quartz.kCGMouseButtonLeft)
    Quartz.CGEventSetIntegerValueField(ev, Quartz.kCGMouseEventClickState, clicks)
    Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)


def click(x, y, clicks=1):
    post(Quartz.kCGEventMouseMoved, x, y)
    time.sleep(0.2)
    for n in range(1, clicks + 1):
        post(Quartz.kCGEventLeftMouseDown, x, y, n)
        time.sleep(0.05)
        post(Quartz.kCGEventLeftMouseUp, x, y, n)
        time.sleep(0.05)


def drag(x_from, x_to, y):
    post(Quartz.kCGEventMouseMoved, x_from, y)
    time.sleep(0.3)
    post(Quartz.kCGEventLeftMouseDown, x_from, y)
    time.sleep(0.3)
    steps = 12
    for i in range(1, steps + 1):
        post(Quartz.kCGEventLeftMouseDragged, x_from + (x_to - x_from) * i / steps, y)
        time.sleep(0.08)
    time.sleep(0.3)
    post(Quartz.kCGEventLeftMouseUp, x_to, y)


def connect(url):
    """Opens the finder with Command+K and types a URL."""
    chord("k", "command down")
    time.sleep(1)
    typed(url)
    time.sleep(0.5)
    code(RETURN)


def close_tab():
    chord("w", "command down")
    time.sleep(1)


def accepted(sshd):
    # With PAM (macOS) the server logs the keyboard-interactive method instead of "password".
    out = sshd.output()
    return out.count("Accepted password") + out.count("Accepted keyboard-interactive/pam")


def ssh_checks(window, device, sshd, user):
    """Host-key card and password prompt against the local sshd."""
    url = f"ssh://{user}@127.0.0.1:{sshd.port}"

    # Cancel on the card stops the connection: the server never sees a login.
    connect(url)
    hit = window.wait_text("Unknown host key")
    device.record("an unknown host key shows its card", bool(hit), f": {hit[:1]}")
    if not hit:
        print("INFO  window texts:", window.texts()[:60], flush=True)
        return
    window.press("Cancel")
    ended = window.wait_text("Session ended")
    device.record("cancelling the host key card ends the session", bool(ended))
    device.record("cancelling the host key card logs nothing in", accepted(sshd) == 0)
    close_tab()
    window.wait_gone("Session ended")

    # Connect once: the next connection asks again, so nothing was stored.
    connect(url)
    hit = window.wait_text("Unknown host key")
    device.record("the card shows again before connect once", bool(hit))
    if not hit:
        print("INFO  texts at failure:", window.texts()[:80], flush=True)
        screenshot("press-card-missing.png")
        return
    window.press("Connect once")
    prompt = window.wait_text("password")
    device.record("connect once goes on to the password prompt", bool(prompt), f": {prompt[:1]}")
    if not prompt:
        print("INFO  texts at failure:", window.texts()[:80], flush=True)
        screenshot("press-connect-once-prompt-missing.png")
    close_tab()
    window.wait_gone("password")
    connect(url)
    hit = window.wait_text("Unknown host key")
    device.record("connect once stores no key", bool(hit), f": {hit[:1]}")
    if not hit:
        return

    # Trust and remember, then the password prompt: cancel it, then type the throwaway password.
    window.press("Trust and remember")
    prompt = window.wait_text("password")
    device.record("trust and remember goes on to the password prompt", bool(prompt), f": {prompt[:1]}")
    if not prompt:
        print("INFO  texts at failure:", window.texts()[:80], flush=True)
        screenshot("press-prompt-missing.png")
        return
    before = accepted(sshd)
    code(ESCAPE)
    ended = window.wait_text("Session ended")
    device.record("cancelling the password prompt ends the session", bool(ended))
    device.record("cancelling the password prompt logs nothing in", accepted(sshd) == before)
    close_tab()
    window.wait_gone("Session ended")
    connect(url)
    prompt = window.wait_text("password")
    device.record("the password prompt shows before typing", bool(prompt), f": {prompt[:1]}")
    if not prompt:
        print("INFO  texts at failure:", window.texts()[:80], flush=True)
        screenshot("press-prompt-missing.png")
        return
    for ch in sshd.password:
        typed(ch)
        time.sleep(0.15)
    code(RETURN)
    end = time.time() + 20
    while time.time() < end and accepted(sshd) == before:
        time.sleep(0.5)
    device.record("the typed password logs in", accepted(sshd) > before)
    if accepted(sshd) <= before:
        print("INFO  sshd log tail:", sshd.output().strip().splitlines()[-12:], flush=True)
        print("INFO  texts after typing:", window.texts()[:60], flush=True)
    close_tab()

    # The key was remembered: no card, and the connection goes on to the password prompt.
    connect(url)
    prompt = window.wait_text("password")
    device.record("a remembered host key goes straight to the password prompt", bool(prompt), f": {prompt[:1]}")
    again = [t for t in window.texts() if "unknown host key" in t.lower()]
    device.record("a remembered host key shows no card", not again)


def grid(window, device):
    """Finds the terminal's first cell and the cell size in points, from what the device prints."""
    x0, y0, w, h = window.frame()
    region = (int(x0), int(y0), int(w), int(h))
    with tempfile.TemporaryDirectory(prefix="linecon-grid-") as tmp:
        a, b = os.path.join(tmp, "a.png"), os.path.join(tmp, "b.png")
        screenshot(a, region)
        device.send(b"\x1b[2J\x1b[H" + b"MMMMMMMMMMMMMMMMMMMM\r\nMMMMMMMMMMMMMMMMMMMM\r\n")
        time.sleep(2)
        screenshot(b, region)
        before, after = Image.open(a).convert("RGB"), Image.open(b).convert("RGB")
    # Screenshots are in pixels; the mouse works in points.
    scale = before.width / region[2]
    diff = ImageChops.difference(before, after).convert("L").point(lambda v: 255 if v > 40 else 0)
    iw, ih = diff.size
    px = diff.load()
    bands, start = [], None
    for y in range(ih):
        row = [x for x in range(iw) if px[x, y]]
        if row and start is None:
            start, lo, hi = y, min(row), max(row)
        elif row:
            lo, hi = min(lo, min(row)), max(hi, max(row))
        elif start is not None:
            bands.append((start, y - 1, lo, hi))
            start = None
    if start is not None:
        bands.append((start, ih - 1, lo, hi))
    widest = max((b[3] - b[2] for b in bands), default=0)
    wide = [b for b in bands if b[3] - b[2] >= 0.7 * widest]
    print(f"grid: {len(bands)} bands, {len(wide)} wide, widest {widest}px, scale {scale}", flush=True)
    if len(wide) < 2 or widest < 40:
        return None
    first, second = wide[0], wide[1]
    cw = (first[3] - first[2] + 1) / 20.0 / scale
    ch = (second[0] - first[0]) / scale
    return {"x": region[0] + first[2] / scale, "y": region[1] + first[0] / scale, "cw": cw, "ch": ch}


def cell_x(g, col, frac):
    return g["x"] + (col + frac) * g["cw"]


def cell_y(g, row):
    return g["y"] + (row + 0.5) * g["ch"]


def run_command(cmd):
    return subprocess.run(cmd, capture_output=True, text=True)


def make_user(user, password):
    r = run_command(["sudo", "-n", "sysadminctl", "-addUser", user, "-password", password])
    if r.returncode == 0:
        # A new account can count as expired to PAM until its policies are cleared.
        p = run_command(["sudo", "-n", "pwpolicy", "-u", user, "-clearaccountpolicies"])
        print(f"INFO  account policies cleared: {p.returncode == 0} {(p.stdout + p.stderr).strip()[:150]}", flush=True)
        g = run_command(["dscl", ".", "-read", "/Groups/com.apple.access_ssh"])
        print(f"INFO  ssh access group exists: {g.returncode == 0}", flush=True)
        if g.returncode == 0:
            a = run_command(["sudo", "-n", "dseditgroup", "-o", "edit", "-a", user, "-t", "user", "com.apple.access_ssh"])
            print(f"INFO  added to the ssh access group: {a.returncode == 0} {(a.stdout + a.stderr).strip()[:100]}", flush=True)
    return r.returncode == 0, r.stdout + r.stderr


def user_exists(user):
    return run_command(["dscl", ".", "-read", f"/Users/{user}"]).returncode == 0


def start_sshd(sshd):
    """Starts sshd under sudo (macOS password logins need root), with a pid file to stop it."""
    sshd.sudo = True
    sshd.start()


def leftovers(device, home, sshd, user, made_user):
    device.record("the portable settings folder is removed", not os.path.exists(home))
    device.record("the local sshd has exited", sshd.stopped())
    if made_user:
        device.record("the throwaway account is removed", not user_exists(user))


def main():
    source = os.path.abspath(sys.argv[1])
    shot = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
    home = tempfile.mkdtemp(prefix="linecon-dialogs-")
    exe = os.path.join(home, "linecon")
    shutil.copy(source, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()

    def evidence(name):
        if shot:
            screenshot(shot)

    device = FakeDevice(banner=b"", on_fail=evidence)
    sshd = local_sshd.LocalSshd()
    user = "lcdlg" + secrets.token_hex(2)
    made_user = False
    try:
        # Letters and digits only: System Events types them without any shift or layout doubt.
        sshd.password = secrets.token_hex(6)
        r_ok, why = make_user(user, sshd.password)
        made_user = r_ok
        if r_ok:
            auth = run_command(["dscl", ".", "-authonly", user, sshd.password])
            print(f"INFO  the account takes its password: {auth.returncode == 0} {auth.stderr.strip()[:100]}", flush=True)
        print(f"INFO  throwaway account {'made' if made_user else 'not made: ' + why}", flush=True)
        if made_user:
            start_sshd(sshd)
            print(f"INFO  sshd runs here on port {sshd.port}", flush=True)
    except Exception as e:
        print(f"INFO  sshd does not run here: {e}", flush=True)

    app = subprocess.Popen([exe])
    window = Window(app.pid)
    try:
        time.sleep(8)
        events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
        time.sleep(1)

        # A connection to a closed port shows its error, readable by a screen reader.
        connect(f"raw://127.0.0.1:{closed_port()}")
        found = window.wait_text("refus")
        device.record("a refused connection shows its reason", bool(found), f": {found[:1]}")
        if not found:
            print("INFO  window texts:", window.texts()[:60], flush=True)
        close_tab()

        # Mouse selection against a known block of text.
        connect(f"raw://127.0.0.1:{device.port}")
        if not device.connected.wait(20):
            device.record("the raw session connects", False)
            return device.report()
        time.sleep(2)
        g = grid(window, device)
        if not device.record("the terminal cell grid is found", g is not None, f": {g}"):
            return device.report()
        device.send(b"\x1b[2J\x1b[H" + "\r\n".join(BLOCK).encode() + b"\r\n")
        time.sleep(2)

        set_clipboard(SENTINEL)
        y0 = cell_y(g, 0)
        drag(cell_x(g, 6, 0.3), cell_x(g, 9, 0.75), y0)
        time.sleep(1)
        chord("c", "command down")
        time.sleep(1)
        got = wait_clipboard_change()
        device.record("dragging over a word copies exactly that word", got == "beta", f": clipboard {got!r}")

        set_clipboard(SENTINEL)
        click(cell_x(g, 14, 0.5), cell_y(g, 0), clicks=2)
        time.sleep(1)
        chord("c", "command down")
        time.sleep(1)
        got = wait_clipboard_change()
        device.record("double-clicking a word copies that word", got == "gamma", f": clipboard {got!r}")

        set_clipboard(SENTINEL)
        click(cell_x(g, 3, 0.5), cell_y(g, 1))
        time.sleep(1)
        chord("c", "command down")
        time.sleep(1)
        got = get_clipboard()
        device.record("clicking elsewhere clears the selection", got == SENTINEL, f": clipboard {got!r}")

        # Paste: one line goes straight in; several lines ask first.
        set_clipboard("show version")
        device.check("Command+V pastes one line as is", lambda: chord("v", "command down"), b"show version")
        set_clipboard("conf t\nno ip route")
        device.check("a multi-line paste sends nothing yet", lambda: chord("v", "command down"), b"")
        card = window.wait_text("Paste 2 lines")
        device.record("a multi-line paste asks first", bool(card), f": {card[:1]}")
        window.press("Cancel")
        gone = window.wait_gone("Paste 2 lines")
        device.record("Cancel closes the paste card", gone)
        device.check("Cancel sends nothing", lambda: time.sleep(1), b"")
        chord("v", "command down")
        window.wait_text("Paste 2 lines")
        device.check("Return on the paste card sends the lines", lambda: code(RETURN), b"conf t\rno ip route")

        device.record("the local sshd and throwaway account are available", sshd.proc is not None and made_user)
        if sshd.proc is not None and made_user:
            ssh_checks(window, device, sshd, user)
        if shot:
            screenshot(shot)
    finally:
        sshd.stop()
        if made_user:
            run_command(["sudo", "-n", "sysadminctl", "-deleteUser", user])
        app.kill()
        for _ in range(20):
            shutil.rmtree(home, ignore_errors=True)
            if not os.path.exists(home):
                break
            time.sleep(0.5)
    leftovers(device, home, sshd, user, made_user)
    return device.report()


if __name__ == "__main__":
    sys.exit(main())
