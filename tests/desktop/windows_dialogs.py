"""Real pointer and clipboard checks in the real window on Windows.

Covers a refused connection (the error is read by its screen reader text), and mouse selection:
drag, double-click a word, and clearing. Results are judged by exact clipboard contents.
The terminal cell grid is found by comparing screenshots, so no position is hard coded.

Usage: python windows_dialogs.py path\\to\\linecon.exe [screenshot.png]
Needs: pip install pywinauto pillow
"""
import ctypes
import os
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

SENTINEL = "stale-clipboard-value"
BLOCK = ["alpha beta gamma", "delta epsilon"]


def set_clipboard(text):
    subprocess.run(["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"], check=True)


def get_clipboard():
    out = subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Get-Clipboard -Raw"], capture_output=True, text=True
    ).stdout
    return out.rstrip("\r\n")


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


def connect(window, url):
    quick = window.child_window(title="Quick connect", control_type="Edit")
    quick.wait("visible", timeout=30)
    quick.click_input()
    keyboard.send_keys(url + "{ENTER}", pause=0.03)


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
    # A spike result for the host-key and password checks that come later.
    sshd = local_sshd.LocalSshd()
    try:
        sshd.start()
        print(f"INFO  unprivileged sshd runs here on port {sshd.port}", flush=True)
    except Exception as e:
        print(f"INFO  unprivileged sshd does not run here: {e}", flush=True)
    finally:
        sshd.stop()

    app = Application(backend="uia").start(exe, timeout=30, wait_for_idle=False)
    try:
        window = app.window(title="linecon0")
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
        # The terminal anchors a drag where the pointer is once egui sees it move
        # (about 6 px after the press, linecon #92), so press a little left of the word.
        x_from, x_to = cell_x(g, 5, 0.3), cell_x(g, 9, 0.75)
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
        got = get_clipboard()
        device.record("dragging over a word copies exactly that word", got == "beta", f": clipboard {got!r}")

        set_clipboard(SENTINEL)
        mouse.double_click(coords=(cell_x(g, 14, 0.5), cell_y(g, 0)))
        time.sleep(1)
        got = get_clipboard()
        device.record("double-clicking a word copies that word", got == "gamma", f": clipboard {got!r}")

        set_clipboard(SENTINEL)
        mouse.click(coords=(cell_x(g, 3, 0.5), cell_y(g, 1)))
        time.sleep(1)
        keyboard.send_keys("^{INSERT}", pause=0.05)
        time.sleep(1)
        got = get_clipboard()
        device.record("clicking elsewhere clears the selection", got == SENTINEL, f": clipboard {got!r}")
        if shot:
            screenshot(shot)
    finally:
        app.kill()
        shutil.rmtree(home, ignore_errors=True)
    return device.report()


if __name__ == "__main__":
    sys.exit(main())
