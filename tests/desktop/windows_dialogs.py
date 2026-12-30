"""Real pointer and clipboard checks in the real window on Windows.

Covers a refused connection (the error is read by its screen reader text), and mouse selection:
drag, double-click a word, clearing, and paste (Shift+Insert, with the multi-line warning). Results are judged by exact clipboard contents.
The terminal cell grid is found by comparing screenshots, so no position is hard coded.

Usage: python windows_dialogs.py path\\to\\linecon.exe [screenshot.png]
Needs: pip install pywinauto pillow
"""
import ctypes
import ctypes.wintypes
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time

try:
    ctypes.windll.shcore.SetProcessDpiAwareness(2)
except Exception:
    pass

from PIL import Image, ImageChops, ImageGrab
from pywinauto import Application, keyboard, mouse

from fake_device import FakeDevice
import local_sshd
from text_match import hits

SENTINEL = "stale-clipboard-value"
BLOCK = ["alpha beta gamma", "delta epsilon"]


def set_clipboard(text):
    subprocess.run(["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"], check=True)


def set_clipboard_text(text):
    """Sets the clipboard to any text, line breaks included, passed on stdin so nothing is quoted."""
    subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
        input=text, text=True, check=True,
    )


def get_clipboard():
    out = subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Get-Clipboard -Raw"], capture_output=True, text=True
    ).stdout
    return out.rstrip("\r\n")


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
    wait_clipboard_change.waited = waited
    if waited > 2:
        print(f"INFO  the copy took {waited:.1f}s to reach the clipboard", flush=True)
    return got


def screenshot(path):
    ImageGrab.grab(all_screens=True).save(path)


def closed_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def texts(window):
    names = []
    for e in window.descendants():
        try:
            t = e.window_text()
        except Exception:
            continue
        if t:
            names.append(t)
    return names


def connect(window, url, timeout=15):
    """Types a URL into Quick connect once the box really has keyboard focus.

    After a tab closes the box can lose focus for a moment, and an Enter sent too early
    opens nothing. Click until the accessibility tree says the box is focused, then type.
    On timeout, dump the control tree and a screenshot and fail.
    """
    quick = window.child_window(title="Quick connect", control_type="Edit")
    quick.wait("visible", timeout=30)
    end = time.time() + timeout
    while time.time() < end:
        quick.click_input()
        time.sleep(0.3)
        try:
            if quick.wrapper_object().has_keyboard_focus():
                keyboard.send_keys(url + "{ENTER}", pause=0.03)
                return
        except Exception:
            pass
        time.sleep(0.5)
    names = [(e.friendly_class_name(), e.window_text()) for e in window.descendants() if e.window_text()]
    print(f"INFO  Quick connect never took focus in {timeout}s; elements: {names[:80]}", flush=True)
    screenshot("press-quick-connect-unfocused.png")
    raise RuntimeError("Quick connect never took keyboard focus")


def wait_text(window, needle, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        found = hits(texts(window), needle)
        if found:
            return found
        time.sleep(0.5)
    return []


def wait_gone(window, needle, timeout=15):
    """Waits until no element's text contains the needle. False on timeout."""
    end = time.time() + timeout
    while time.time() < end:
        if not hits(texts(window), needle):
            return True
        time.sleep(0.3)
    return False


def press(window, title, timeout=20, shot=None):
    """Waits for the button to exist and be enabled, then clicks it.

    The card text can appear a moment before its buttons reach the accessibility tree,
    so wait on the button itself. On failure, dump the control tree and a screenshot.

    The app acts on the pointer as it last saw it. A click that jumps the pointer and
    presses at once can reach the app before the move does, and then lands where the
    pointer was (often on the last card's button, now gone), so nothing happens. Move
    onto the button and let the app see it there before pressing, as windows_menus does.
    """
    button = window.child_window(title=title, control_type="Button")
    end = time.time() + timeout
    last = None
    while time.time() < end:
        try:
            if button.exists() and button.is_enabled() and button.is_visible():
                rect = button.rectangle()
                # A card settles into place after it shows, and its buttons move: Later and
                # Restart now sit side by side. Press only once the button has held still.
                time.sleep(0.7)
                if button.rectangle() != rect:
                    continue
                centre = rect.mid_point()
                mouse.move(coords=(centre.x, centre.y))
                time.sleep(0.3)
                mouse.click(coords=(centre.x, centre.y))
                return rect
        except Exception as e:
            last = e
        time.sleep(0.3)
    names = [(e.friendly_class_name(), e.window_text()) for e in window.descendants() if e.window_text()]
    print(f"INFO  no button {title!r} after {timeout}s ({last}); elements: {names[:80]}", flush=True)
    screenshot(shot or f"press-{title.replace(' ', '-')}-failed.png")
    raise RuntimeError(f"button {title!r} never became available")


def press_until(window, title, done, settle=8, shot=None):
    """Presses the button without the pointer first, and checks `done()` after each way in.

    The pointer is the unreliable way in here: on the CI desktop a press on a card sometimes
    does nothing, and once it started the program's restart (the Restart now button next to
    Later). The button's own accessibility action cannot land on a neighbour, so try that
    first, then Space, then Enter, and the mouse last. The INFO lines say which one worked.
    """
    button = window.child_window(title=title, control_type="Button")
    end = time.time() + 30
    last = None
    while time.time() < end:
        try:
            if button.exists() and button.is_enabled() and button.is_visible():
                break
        except Exception as e:
            last = e
        time.sleep(0.3)
    else:
        screenshot(shot or f"press-{title.replace(' ', '-')}-failed.png")
        raise RuntimeError(f"button {title!r} never became available ({last})")
    time.sleep(0.7)
    for way in ("invoke", "space", "enter", "mouse"):
        try:
            if way == "invoke":
                button.invoke()
            elif way == "mouse":
                rect = button.rectangle()
                centre = rect.mid_point()
                print(f"INFO  {title!r}: mouse at {centre.x},{centre.y} of {rect}", flush=True)
                mouse.move(coords=(centre.x, centre.y))
                time.sleep(0.3)
                mouse.click(coords=(centre.x, centre.y))
            else:
                button.set_focus()
                button.type_keys("{SPACE}" if way == "space" else "{ENTER}")
        except Exception as e:
            print(f"INFO  {title!r}: could not {way}: {e}", flush=True)
            continue
        if done(settle):
            print(f"INFO  {title!r}: {way} worked", flush=True)
            return
        print(f"INFO  {title!r}: {way} did nothing", flush=True)
    screenshot(shot or f"press-{title.replace(' ', '-')}-failed.png")


def accepted(sshd):
    return sshd.output().count("Accepted password")


# LINECON_DIALOGS_ROUNDS=N answers the card with Connect once N times, to catch a rare miss.
ROUNDS = int(os.environ.get("LINECON_DIALOGS_ROUNDS") or 1)


def cursor():
    point = ctypes.wintypes.POINT()
    ctypes.windll.user32.GetCursorPos(ctypes.byref(point))
    return (point.x, point.y)


def connect_once(window, device, sshd, url, n):
    """Answers the open card with Connect once, then checks the next connection asks again.

    When no password prompt follows, says which of three things happened: the card is still
    up (the click was not taken), the session ended (the connection dropped), or neither
    (the session stalled after the answer). Then the sshd log and a screenshot.
    """
    tag = f" (round {n})" if ROUNDS > 1 else ""
    clicked = press(window, "Connect once")
    at = cursor()
    foreground = ctypes.windll.user32.GetForegroundWindow() == window.wrapper_object().handle
    prompt = wait_text(window, "password")
    device.record("connect once goes on to the password prompt" + tag, bool(prompt), f": {prompt[:1]}")
    if not prompt:
        card = window.child_window(title="Connect once", control_type="Button").exists(timeout=0)
        ended = any("session ended" in t.lower() for t in texts(window))
        seen = "card still up" if card else "session ended" if ended else "no card, no prompt"
        print(f"INFO  after connect once: {seen}; button {clicked}, cursor {at}, foreground {foreground}", flush=True)
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        print("INFO  sshd log tail:", sshd.output()[-1200:], flush=True)
        screenshot(f"press-connect-once-prompt-missing{n}.png")
    keyboard.send_keys("^+w", pause=0.05)
    wait_gone(window, "password")
    connect(window, url)
    hit = wait_text(window, "New host key")
    device.record("connect once stores no key" + tag, bool(hit), f": {hit[:1]}")
    return bool(hit)


def ssh_checks(window, device, sshd, user):
    """Host-key card and password prompt against the local sshd."""
    url = f"ssh://{user}@127.0.0.1:{sshd.port}"

    # Cancel on the card stops the connection: the server never sees a login.
    connect(window, url)
    hit = wait_text(window, "New host key")
    device.record("an unknown host key shows its card", bool(hit), f": {hit[:1]}")
    if not hit:
        print("INFO  window texts:", texts(window)[:60], flush=True)
        return
    clicked = press(window, "Cancel")
    at = cursor()
    # The card is gone and the tab says the session ended: the choice was taken.
    ended = wait_text(window, "Session ended")
    device.record("cancelling the host key card ends the session", bool(ended))
    if not ended:
        card = window.child_window(title="Trust and remember", control_type="Button").exists(timeout=0)
        print(f"INFO  after Cancel: {'card still up' if card else 'card gone'}; button {clicked}, cursor {at}", flush=True)
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        screenshot("press-host-key-cancel-no-end.png")
    device.record("cancelling the host key card logs nothing in", accepted(sshd) == 0)
    keyboard.send_keys("^+w", pause=0.05)
    wait_gone(window, "Session ended")

    # Connect once: the next connection asks again, so nothing was stored, and it goes on
    # to the password prompt, which proves the choice was taken.
    connect(window, url)
    hit = wait_text(window, "New host key")
    device.record("the card shows again before connect once", bool(hit))
    if not hit:
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        screenshot("press-card-missing.png")
        return
    for n in range(1, ROUNDS + 1):
        if not connect_once(window, device, sshd, url, n):
            return

    # Trust and remember, then the password prompt: cancel it, then type the throwaway password.
    press(window, "Trust and remember")
    prompt = wait_text(window, "password")
    device.record("trust and remember goes on to the password prompt", bool(prompt), f": {prompt[:1]}")
    if not prompt:
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        screenshot("press-prompt-missing.png")
        return
    before = accepted(sshd)
    keyboard.send_keys("{ESC}", pause=0.05)
    ended = wait_text(window, "Session ended")
    device.record("cancelling the password prompt ends the session", bool(ended))
    if not ended:
        still = hits(texts(window), "password")
        print(f"INFO  after Escape: password prompt {'still up' if still else 'gone'}; cursor {cursor()}", flush=True)
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        screenshot("press-password-cancel-no-end.png")
    device.record("cancelling the password prompt logs nothing in", accepted(sshd) == before)
    keyboard.send_keys("^+w", pause=0.05)
    wait_gone(window, "Session ended")
    connect(window, url)
    prompt = wait_text(window, "password")
    device.record("the password prompt shows before typing", bool(prompt), f": {prompt[:1]}")
    if not prompt:
        print("INFO  texts at failure:", texts(window)[:80], flush=True)
        screenshot("press-prompt-missing.png")
        return
    # A question takes no Enter in its first half second, and this types the password faster.
    time.sleep(1)
    keyboard.send_keys(sshd.password + "{ENTER}", pause=0.03)
    end = time.time() + 20
    while time.time() < end and accepted(sshd) == before:
        time.sleep(0.5)
    device.record("the typed password logs in", accepted(sshd) > before)
    keyboard.send_keys("^+w", pause=0.05)
    time.sleep(1)

    # The key was remembered: no card, and the connection did get past host key checking
    # (the password prompt shows).
    connect(window, url)
    prompt = wait_text(window, "password")
    device.record("a remembered host key goes straight to the password prompt", bool(prompt), f": {prompt[:1]}")
    again = hits(texts(window), "new host key")
    device.record("a remembered host key shows no card", not again)


def paste_checks(window, device):
    """Shift+Insert pastes the exact bytes; a multi-line paste asks first and follows the answer."""
    one = "show version"
    set_clipboard_text(one)
    device.check("Shift+Insert pastes a single line as is", lambda: keyboard.send_keys("+{INSERT}", pause=0.05), one.encode())

    many = "conf t\nno ip route"
    set_clipboard_text(many)
    device.take()
    keyboard.send_keys("+{INSERT}", pause=0.05)
    hit = wait_text(window, "Paste 2 lines")
    device.record("a multi-line paste asks first", bool(hit), f": {hit[:1]}")
    if not hit:
        screenshot("press-paste-card-missing.png")
        return
    time.sleep(1)
    device.record("nothing is sent while the paste card is open", device.take() == b"")
    press(window, "Cancel")
    device.record("the paste card closes on Cancel", wait_gone(window, "Paste 2 lines"))
    time.sleep(1)
    device.record("cancelling a multi-line paste sends nothing", device.take() == b"")

    keyboard.send_keys("+{INSERT}", pause=0.05)
    hit = wait_text(window, "Paste 2 lines")
    device.record("the paste card shows again", bool(hit))
    if not hit:
        return
    # The sidebar has a Paste button too, so a lookup by name is ambiguous: answer with Enter.
    device.check("answering Paste sends the lines with carriage returns", lambda: keyboard.send_keys("{ENTER}", pause=0.05), b"conf t\rno ip route")


def grid(window, device, shot):
    """Finds the terminal's first cell and the cell size, from what the device prints."""
    rect = window.rectangle()
    box = (rect.left, rect.top, rect.right, rect.bottom)
    before = ImageGrab.grab(bbox=box).convert("RGB")
    device.send(b"\x1b[2J\x1b[H" + b"MMMMMMMMMMMMMMMMMMMM\r\nMMMMMMMMMMMMMMMMMMMM\r\n")
    time.sleep(2)
    after = ImageGrab.grab(bbox=box).convert("RGB")
    diff = ImageChops.difference(before, after).convert("L").point(lambda v: 255 if v > 40 else 0)
    w, h = diff.size
    px = diff.load()
    bands, start = [], None
    for y in range(h):
        row = [x for x in range(w) if px[x, y]]
        if row and start is None:
            start, lo, hi = y, min(row), max(row)
        elif row:
            lo, hi = min(lo, min(row)), max(hi, max(row))
        elif start is not None:
            bands.append((start, y - 1, lo, hi))
            start = None
    if start is not None:
        bands.append((start, h - 1, lo, hi))
    widest = max((b[3] - b[2] for b in bands), default=0)
    wide = [b for b in bands if b[3] - b[2] >= 0.7 * widest]
    print(f"grid: {len(bands)} bands, {len(wide)} wide, widest {widest}px", flush=True)
    if len(wide) < 2 or widest < 40:
        return None
    first, second = wide[0], wide[1]
    cw = (first[3] - first[2] + 1) / 20.0
    ch = second[0] - first[0]
    # Glyph bounds sit inside the cell, so the cell starts a little before the ink.
    return {"x": rect.left + first[2], "y": rect.top + first[0], "cw": cw, "ch": ch}


def cell_x(g, col, frac):
    return int(g["x"] + (col + frac) * g["cw"])


def cell_y(g, row):
    return int(g["y"] + (row + 0.5) * g["ch"])


def leftovers(device, home, sshd, user, made_user):
    """After cleanup nothing of this run is left: portable folder, sshd, throwaway account."""
    time.sleep(1)
    device.record("the portable settings folder is removed", not os.path.exists(home))
    if sshd.proc is not None:
        device.record("the local sshd has exited", sshd.proc.poll() is not None)
    if made_user:
        gone = subprocess.run(["net", "user", user], capture_output=True).returncode != 0
        device.record("the throwaway account is removed", gone)


def main():
    source = os.path.abspath(sys.argv[1])
    shot = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
    home = tempfile.mkdtemp(prefix="linecon-dialogs-")
    exe = os.path.join(home, "linecon.exe")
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
        sshd.start()
        print(f"INFO  unprivileged sshd runs here on port {sshd.port}", flush=True)
        r = subprocess.run(["net", "user", user, sshd.password, "/add"], capture_output=True, text=True)
        made_user = r.returncode == 0
        print(f"INFO  throwaway account {'made' if made_user else 'not made: ' + r.stdout + r.stderr}", flush=True)
    except Exception as e:
        print(f"INFO  unprivileged sshd does not run here: {e}", flush=True)

    app = Application(backend="uia").start(exe, timeout=30, wait_for_idle=False)
    try:
        window = app.window(title_re="(.* - )?linecon0$")
        window.wait("visible ready", timeout=60)
        window.set_focus()

        # A connection to a closed port shows its error, readable by a screen reader.
        connect(window, f"raw://127.0.0.1:{closed_port()}")
        time.sleep(4)
        found = [t for t in texts(window) if "refus" in t.lower()]
        device.record("a refused connection shows its reason", bool(found), f": {found[:1]}")
        if not found:
            print("INFO  window texts:", texts(window)[:60], flush=True)
        keyboard.send_keys("^+w", pause=0.05)
        time.sleep(1)

        # Mouse selection against a known block of text.
        connect(window, f"raw://127.0.0.1:{device.port}")
        if not device.connected.wait(20):
            device.record("the raw session connects", False)
            return device.report()
        time.sleep(2)
        g = grid(window, device, shot)
        if not device.record("the terminal cell grid is found", g is not None, f": {g}"):
            return device.report()
        device.send(b"\x1b[2J\x1b[H" + "\r\n".join(BLOCK).encode() + b"\r\n")
        time.sleep(2)

        set_clipboard(SENTINEL)
        y0 = cell_y(g, 0)
        x_from, x_to = cell_x(g, 6, 0.3), cell_x(g, 9, 0.75)
        mouse.move(coords=(x_from, y0))
        time.sleep(0.3)
        mouse.press(coords=(x_from, y0))
        time.sleep(0.3)
        steps = 12
        for i in range(1, steps + 1):
            mouse.move(coords=(int(x_from + (x_to - x_from) * i / steps), y0))
            time.sleep(0.08)
        time.sleep(0.3)
        mouse.release(coords=(x_to, y0))
        time.sleep(1)
        got = wait_clipboard_change()
        device.record("dragging over a word copies exactly that word", got == "beta", f": clipboard {got!r}")

        set_clipboard(SENTINEL)
        # Rest the pointer on the word first, as the drag does: the window sees the pointer
        # over the terminal for a frame before the two clicks arrive.
        word = (cell_x(g, 14, 0.5), cell_y(g, 0))
        mouse.move(coords=word)
        time.sleep(0.5)
        clicked_at = time.monotonic()
        mouse.double_click(coords=word)
        click_took = time.monotonic() - clicked_at
        time.sleep(1)
        got = wait_clipboard_change()
        # The app counts a double-click from its frame times, so a stalled frame between the
        # two clicks (over 0.3 s) reads as two single clicks. These numbers tell that apart
        # from a slow copy when the check fails.
        device.record(
            "double-clicking a word copies that word",
            got == "gamma",
            f": clipboard {got!r}, double_click call took {click_took:.2f}s, "
            f"waited {wait_clipboard_change.waited:.1f}s for the clipboard",
        )

        set_clipboard(SENTINEL)
        mouse.click(coords=(cell_x(g, 3, 0.5), cell_y(g, 1)))
        time.sleep(1)
        keyboard.send_keys("^{INSERT}", pause=0.05)
        time.sleep(1)
        got = get_clipboard()
        device.record("clicking elsewhere clears the selection", got == SENTINEL, f": clipboard {got!r}")
        paste_checks(window, device)
        device.record("the local sshd and throwaway account are available", sshd.proc is not None and made_user)
        if sshd.proc is not None and made_user:
            ssh_checks(window, device, sshd, user)
        if shot:
            screenshot(shot)
    finally:
        sshd.stop()
        if made_user:
            subprocess.run(["net", "user", user, "/delete"], capture_output=True)
        app.kill()
        # Windows keeps the files of a just-killed program locked for a moment.
        for _ in range(20):
            shutil.rmtree(home, ignore_errors=True)
            if not os.path.exists(home):
                break
            time.sleep(0.5)
    leftovers(device, home, sshd, user, made_user)
    return device.report()


if __name__ == "__main__":
    sys.exit(main())
