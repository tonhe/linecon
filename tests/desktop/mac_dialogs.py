"""Real dialog, pointer and clipboard checks in the real window on macOS.

The macOS twin of windows_dialogs.py. Keys go through System Events, and the window's
accessibility tree is read through System Events too, so the shell running this needs
Accessibility access (GitHub's macOS runners grant it). The pointer is driven with Quartz
events. Results are judged by exact clipboard contents, screen reader names and the server's
own log of logins. The terminal cell grid is found by comparing screenshots.

The password prompt needs a real login, so a throwaway local account is made with
sysadminctl, and sshd runs under sudo for the run. Both are removed on exit. Steps, exit
codes and settings are in steps.py.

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

import steps as steps_module
from fake_device import FakeDevice
from steps import Unusable
import local_sshd

SENTINEL = "stale-clipboard-value"
BLOCK = ["alpha beta gamma", "delta epsilon"]
RETURN, ESCAPE = 36, 53

# Where a copy that is not portable would keep its settings. A run must not create it.
USER_SETTINGS = os.path.expanduser("~/Library/Application Support/linecon")
# The user's own OpenSSH known hosts. linecon keeps its own, so a run must not change this.
USER_KNOWN_HOSTS = os.path.expanduser("~/.ssh/known_hosts")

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

run = {}


class Missing(RuntimeError):
    """System Events could not find the element a script named (error -1719). Access is
    fine, or it would have said so: the menu item or window is not there (yet)."""


def events(script):
    done = subprocess.run(
        ["osascript", "-e", f'tell application "System Events" to {script}'],
        capture_output=True, text=True,
    )
    if done.returncode != 0:
        if "-1719" in done.stderr:
            raise Missing(done.stderr.strip()[:300])
        if "assistive" in done.stderr or "-25211" in done.stderr:
            raise Unusable("this shell has no Accessibility access, so it cannot press keys")
        raise RuntimeError(f"System Events refused {script!r}: {done.stderr.strip()}")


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


def file_state(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError:
        return None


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

    def count(self, text):
        """How many elements show this text. A label can carry it as both its name and its
        value, so counting texts would count it twice."""
        return sum(1 for _, texts, _ in self.elements() if text in texts)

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
        """Waits for the button, then clicks its middle with a real mouse click. Returns the
        texts seen when no such button showed, or None once it was clicked."""
        end = time.time() + timeout
        seen = []
        while time.time() < end:
            seen = self.elements()
            for role, texts, box in seen:
                if role == "AXButton" and title in texts and box and box[2] > 0:
                    click(box[0] + box[2] / 2, box[1] + box[3] / 2)
                    return None
            time.sleep(0.5)
        return [t for _, texts, _ in seen for t in texts][:40]


def post(kind, x, y, clicks=1):
    import Quartz

    ev = Quartz.CGEventCreateMouseEvent(None, kind, (x, y), Quartz.kCGMouseButtonLeft)
    Quartz.CGEventSetIntegerValueField(ev, Quartz.kCGMouseEventClickState, clicks)
    Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)


def click(x, y, clicks=1):
    import Quartz

    post(Quartz.kCGEventMouseMoved, x, y)
    time.sleep(0.2)
    for n in range(1, clicks + 1):
        post(Quartz.kCGEventLeftMouseDown, x, y, n)
        time.sleep(0.05)
        post(Quartz.kCGEventLeftMouseUp, x, y, n)
        time.sleep(0.05)


def drag(x_from, x_to, y):
    import Quartz

    post(Quartz.kCGEventMouseMoved, x_from, y)
    time.sleep(0.3)
    post(Quartz.kCGEventLeftMouseDown, x_from, y)
    time.sleep(0.3)
    count = 12
    for i in range(1, count + 1):
        post(Quartz.kCGEventLeftMouseDragged, x_from + (x_to - x_from) * i / count, y)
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


class Checks:
    """The steps, with the window's waits folded in so each failure says what was on screen."""

    def __init__(self, steps, window):
        self.steps = steps
        self.window = window

    def check(self, name, ok, expected, seen):
        self.steps.check(name, ok, expected, seen)

    def shows(self, name, needle):
        hit = self.window.wait_text(needle)
        self.check(name, bool(hit), f"{needle!r} on screen", f"window texts {self.window.texts()[:40]}")

    def gone(self, name, needle):
        self.check(name, self.window.wait_gone(needle), f"{needle!r} gone", "still on screen")

    def press(self, title):
        missing = self.window.press(title)
        self.check(f"the {title} button can be pressed", missing is None, f"a {title!r} button", f"window texts {missing}")

    def device(self, name, device, press, wanted):
        got = device.sent(press, wanted)
        self.check(name, got == wanted, f"device gets {wanted!r}", f"it got {got!r}")

    def clipboard(self, name, wanted):
        time.sleep(1)
        # A copy can land late on a slow machine; the clear check reads the sentinel at once.
        got = get_clipboard() if wanted == SENTINEL else wait_clipboard_change()
        self.check(name, got == wanted, f"clipboard {wanted!r}", f"clipboard {got!r}")


def ssh_checks(c, sshd, user):
    """Host-key card and password prompt against the local sshd."""
    url = f"ssh://{user}@127.0.0.1:{sshd.port}"

    # Cancel on the card stops the connection: the server never sees a login.
    connect(url)
    c.shows("an unknown host key shows its card", "New host key")
    c.press("Cancel")
    c.shows("cancelling the host key card ends the session", "Session ended")
    c.check("cancelling the host key card logs nothing in", accepted(sshd) == 0, "no login", f"{accepted(sshd)} logins")
    close_tab()
    c.gone("closing the ended session's tab", "Session ended")

    # Connect once: the next connection asks again, so nothing was stored.
    connect(url)
    c.shows("the card shows again before connect once", "New host key")
    c.press("Connect once")
    c.shows("connect once goes on to the password prompt", "password")
    close_tab()
    c.gone("closing the prompt's tab", "password")
    connect(url)
    c.shows("connect once stores no key", "New host key")

    # Trust and remember, then the password prompt: cancel it, then type the throwaway password.
    c.press("Trust and remember")
    c.shows("trust and remember goes on to the password prompt", "password")
    before = accepted(sshd)
    code(ESCAPE)
    c.shows("cancelling the password prompt ends the session", "Session ended")
    c.check("cancelling the password prompt logs nothing in", accepted(sshd) == before, "no new login",
            f"{accepted(sshd) - before} new logins")
    close_tab()
    c.gone("closing the cancelled prompt's tab", "Session ended")
    connect(url)
    c.shows("the password prompt shows before typing", "password")
    for ch in sshd.password:
        typed(ch)
        time.sleep(0.15)
    code(RETURN)
    end = time.time() + 20
    while time.time() < end and accepted(sshd) == before:
        time.sleep(0.5)
    c.check("the typed password logs in", accepted(sshd) > before, "a login in the server's log",
            f"none; sshd log ends {sshd.output().strip().splitlines()[-6:]}")
    close_tab()

    # The key was remembered: no card, and the connection goes on to the password prompt.
    connect(url)
    c.shows("a remembered host key goes straight to the password prompt", "password")
    again = [t for t in c.window.texts() if "new host key" in t.lower()]
    c.check("a remembered host key shows no card", not again, "no card", f"{again[:1]}")


def grid(window, device):
    """Finds the terminal's first cell and the cell size in points, from what the device prints."""
    from PIL import Image, ImageChops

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
    # Not the scrollbar strip: its thumb appears with the first line of history, beside every
    # row, and would join them into one band.
    diff = diff.crop((0, 0, diff.width - round(12 * scale), diff.height))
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
    if r.returncode != 0:
        return r.stdout + r.stderr
    # A new account can count as expired to PAM until its policies are cleared.
    run_command(["sudo", "-n", "pwpolicy", "-u", user, "-clearaccountpolicies"])
    if run_command(["dscl", ".", "-read", "/Groups/com.apple.access_ssh"]).returncode == 0:
        run_command(["sudo", "-n", "dseditgroup", "-o", "edit", "-a", user, "-t", "user", "com.apple.access_ssh"])
    return None


def user_exists(user):
    return run_command(["dscl", ".", "-read", f"/Users/{user}"]).returncode == 0


def run_once(binary, steps):
    if sys.platform != "darwin":
        raise Unusable("this check needs macOS")
    try:
        import Quartz  # noqa: F401
        import PIL  # noqa: F401
    except ImportError as missing:
        raise Unusable(f"a Python package is missing: {missing}")
    home = tempfile.mkdtemp(prefix="linecon-dialogs-")
    exe = os.path.join(home, "linecon")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()
    sshd = local_sshd.LocalSshd()
    # Letters and digits only: System Events types them without any shift or layout doubt.
    sshd.password = secrets.token_hex(6)
    user = "lcdlg" + secrets.token_hex(2)
    run.clear()
    run.update(home=home, sshd=sshd, user=user, made_user=False,
               settings_before=os.path.exists(USER_SETTINGS), known_hosts=file_state(USER_KNOWN_HOSTS))

    device = FakeDevice(banner=b"")
    app = None
    try:
        why = make_user(user, sshd.password)
        if why is not None:
            raise Unusable(f"no throwaway account (sudo sysadminctl): {why.strip()[:200]}")
        run["made_user"] = True
        if run_command(["dscl", ".", "-authonly", user, sshd.password]).returncode != 0:
            raise Unusable("the throwaway account does not take its password")
        sshd.sudo = True
        try:
            sshd.start()
        except Exception as e:
            raise Unusable(f"sshd does not run here: {e}")

        app = subprocess.Popen([exe])
        window = Window(app.pid)
        c = Checks(steps, window)
        time.sleep(8)
        c.check("the window opens", app.poll() is None, "the program running", f"it exited with {app.returncode}")
        events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
        time.sleep(1)

        # A connection to a closed port shows its error, readable by a screen reader.
        connect(f"raw://127.0.0.1:{closed_port()}")
        c.shows("a refused connection shows its reason", "refus")
        close_tab()

        # Mouse selection against a known block of text.
        connect(f"raw://127.0.0.1:{device.port}")
        c.check("the raw session connects", device.connected.wait(20), "a connection within 20 s", "none")
        time.sleep(2)
        g = grid(window, device)
        c.check("the terminal cell grid is found", g is not None, "two rows of wide bands", "no grid")
        device.send(b"\x1b[2J\x1b[H" + "\r\n".join(BLOCK).encode() + b"\r\n")
        time.sleep(2)

        set_clipboard(SENTINEL)
        drag(cell_x(g, 6, 0.3), cell_x(g, 9, 0.75), cell_y(g, 0))
        time.sleep(1)
        chord("c", "command down")
        c.clipboard("dragging over a word copies exactly that word", "beta")

        set_clipboard(SENTINEL)
        clicked_at = time.monotonic()
        click(cell_x(g, 14, 0.5), cell_y(g, 0), clicks=2)
        # A slow click call means the two clicks were too far apart to count as a double-click.
        print(f"INFO  the double-click took {time.monotonic() - clicked_at:.2f}s to post", flush=True)
        time.sleep(1)
        chord("c", "command down")
        c.clipboard("double-clicking a word copies that word", "gamma")

        set_clipboard(SENTINEL)
        click(cell_x(g, 3, 0.5), cell_y(g, 1))
        time.sleep(1)
        chord("c", "command down")
        c.clipboard("clicking elsewhere clears the selection", SENTINEL)

        # Paste: one line goes straight in; several lines ask first.
        set_clipboard("show version")
        c.device("Command+V pastes one line as is", device, lambda: chord("v", "command down"), b"show version")
        set_clipboard("conf t\nno ip route")
        c.device("a multi-line paste sends nothing yet", device, lambda: chord("v", "command down"), b"")
        c.shows("a multi-line paste asks first", "Paste 2 lines")
        c.press("Cancel")
        c.gone("Cancel closes the paste card", "Paste 2 lines")
        c.device("Cancel sends nothing", device, lambda: time.sleep(1), b"")
        chord("v", "command down")
        c.shows("the paste card shows again", "Paste 2 lines")
        c.device("Return on the paste card sends the lines", device, lambda: code(RETURN), b"conf t\rno ip route")
        # The session is still connected, so closing its tab asks first.
        close_tab()
        c.shows("closing the connected session's tab asks first", "The session is connected")
        c.press("Close")
        c.check("Close ends the raw session", device.closed.wait(10), "the connection closed", "still open")

        ssh_checks(c, sshd, user)
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
    finally:
        sshd.stop()
        if run["made_user"]:
            run_command(["sudo", "-n", "sysadminctl", "-deleteUser", user])
        if app:
            app.kill()
            app.wait(10)
        for _ in range(20):
            shutil.rmtree(home, ignore_errors=True)
            if not os.path.exists(home):
                break
            time.sleep(0.5)


def leftovers():
    left = []
    if os.path.exists(run["home"]):
        left.append(f"the portable copy at {run['home']}")
    if os.path.exists(USER_SETTINGS) and not run["settings_before"]:
        left.append(f"settings at {USER_SETTINGS}")
    if file_state(USER_KNOWN_HOSTS) != run["known_hosts"]:
        left.append(f"a change to {USER_KNOWN_HOSTS}")
    if not run["sshd"].stopped():
        left.append("the local sshd")
    if run["made_user"] and user_exists(run["user"]):
        left.append(f"the account {run['user']}")
    found = subprocess.run(["pgrep", "-f", run["home"]], capture_output=True, text=True).stdout.split()
    if found:
        left.append(f"processes {', '.join(found)}")
    return left


if __name__ == "__main__":
    sys.exit(steps_module.main(run_once, leftovers))
