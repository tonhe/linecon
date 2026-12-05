#!/usr/bin/env python3
"""Times typing and tear-off with one window and with six, each extra one busy.

Runs inside the image from tests/gui/Dockerfile, with no network and no lab: the
sessions are raw TCP to small servers in this script. One server only echoes, for the
window being typed into. The others echo and also stream lines without pause, so their
windows redraw all the time.

It reports, for one window, then six with five busy, then the same six with the streams
paused:
  - echo: time from a key press to the first changed pixel in the typed window, median
    and 90th percentile of SAMPLES presses
  - frames: frames per second and milliseconds to build each, from LINECON_FRAME_STATS
and for each window torn off with "Move tab to new window", the time from the key that
runs it to the new window being on screen and painted.

Keys go in through XTEST and the screen is read with XGetImage, both through ctypes, so
the timer does not include starting a process.
"""
import ctypes
import ctypes.util
import hashlib
import os
import socket
import statistics
import subprocess
import sys
import threading
import time

OUT = "/out"
HOME = "/tmp/h"
STATS = f"{OUT}/frames.txt"
SAMPLES = 25
BUSY = 5
PORT = 7000

x11 = ctypes.CDLL(ctypes.util.find_library("X11"))
xtst = ctypes.CDLL(ctypes.util.find_library("Xtst"))
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
x11.XKeysymToKeycode.restype = ctypes.c_ubyte
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
x11.XFree.argtypes = [ctypes.c_void_p]
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]


class XImage(ctypes.Structure):
    _fields_ = [
        ("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int),
        ("format", ctypes.c_int), ("data", ctypes.c_void_p), ("byte_order", ctypes.c_int),
        ("bitmap_unit", ctypes.c_int), ("bitmap_bit_order", ctypes.c_int),
        ("bitmap_pad", ctypes.c_int), ("depth", ctypes.c_int),
        ("bytes_per_line", ctypes.c_int), ("bits_per_pixel", ctypes.c_int),
    ]


x11.XGetImage.restype = ctypes.POINTER(XImage)
x11.XGetImage.argtypes = [
    ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint,
    ctypes.c_uint, ctypes.c_ulong, ctypes.c_int,
]
display = None
root = None
streaming = threading.Event()
streaming.set()


def grab(box):
    """A digest of the screen inside box (left, top, width, height)."""
    left, top, width, height = box
    image = x11.XGetImage(display, root, left, top, width, height, 0xFFFFFFFF, 2)  # ZPixmap
    if not image:
        return None
    size = image.contents.bytes_per_line * image.contents.height
    digest = hashlib.blake2b(ctypes.string_at(image.contents.data, size), digest_size=16).digest()
    x11.XFree(image.contents.data)
    x11.XFree(image)
    return digest


def press(*names):
    """Presses the keys together and lets them go, through XTEST."""
    codes = [x11.XKeysymToKeycode(display, x11.XStringToKeysym(n.encode())) for n in names]
    for code in codes:
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
    for code in reversed(codes):
        xtst.XTestFakeKeyEvent(display, code, 0, 0)
    x11.XFlush(display)


def sh(*args):
    return subprocess.run(args, capture_output=True, text=True)


def serve(port, busy):
    """Echoes what it gets. A busy one also sends a numbered line every 5 ms."""
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", port))
    listener.listen()

    def client(conn):
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        lock = threading.Lock()
        if busy:
            def stream():
                n = 0
                try:
                    while True:
                        streaming.wait()
                        n += 1
                        with lock:
                            conn.sendall(f"busy {port} line {n} {'.' * 60}\r\n".encode())
                        time.sleep(0.005)
                except OSError:
                    pass
            threading.Thread(target=stream, daemon=True).start()
        try:
            while data := conn.recv(4096):
                with lock:
                    conn.sendall(data.replace(b"\r", b"\r\n"))
        except OSError:
            pass

    def accept():
        while True:
            conn, _ = listener.accept()
            threading.Thread(target=client, args=(conn,), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()


def windows():
    found = []
    for wid in sh("xdotool", "search", "--onlyvisible", "--class", "linecon").stdout.split():
        geo = dict(
            line.split("=", 1)
            for line in sh("xdotool", "getwindowgeometry", "--shell", wid).stdout.split()
        )
        found.append((wid, int(geo["X"]), int(geo["Y"]), int(geo["WIDTH"]), int(geo["HEIGHT"])))
    return found


def type_text(text):
    sh("xdotool", "type", "--delay", "30", text)
    time.sleep(0.3)


QUICK_BOX = (124, 65)  # the sidebar's quick connect box, from the top left xdotool reports


def click_at(x, y):
    sh("xdotool", "mousemove", str(int(x)), str(int(y)))
    time.sleep(0.15)
    sh("xdotool", "click", "1")
    time.sleep(0.4)


def connect(main, port):
    """A new tab in the main window, raw to the given port, through quick connect."""
    _, x, y, _, _ = [w for w in windows() if w[0] == main][0]
    click_at(x + QUICK_BOX[0], y + QUICK_BOX[1])
    type_text(f"raw://127.0.0.1:{port}")
    press("Return")
    time.sleep(1.5)


def place(main):
    """The typed window on the left half, the others stacked on the right, so none covers it."""
    sh("xdotool", "windowsize", main, "640", "760")
    sh("xdotool", "windowmove", main, "0", "0")
    others = [w for w in windows() if w[0] != main]
    for n, w in enumerate(others):
        sh("xdotool", "windowsize", w[0], "620", "400")
        sh("xdotool", "windowmove", w[0], "650", str(60 * n))
    time.sleep(1.5)


def focus_terminal(main):
    _, x, y, w, h = [w for w in windows() if w[0] == main][0]
    click_at(x + w * 2 // 3, y + h // 2)


def terminal_box(main):
    """The terminal side of the typed window, right of the sidebar, where the echo appears."""
    _, x, y, w, h = [w for w in windows() if w[0] == main][0]
    # xdotool puts the top 20 pixels lower than the screen shows it.
    return (x + 250, y + 10, w - 260, h - 60)


def echo_times(box):
    times = []
    for i in range(SAMPLES):
        if i and i % 20 == 0:
            press("Return")
            time.sleep(0.4)
        before = grab(box)
        start = time.perf_counter()
        press("x")
        while grab(box) == before:
            if time.perf_counter() - start > 3:
                break
        times.append((time.perf_counter() - start) * 1000)
        time.sleep(0.25)
    press("Return")
    return times


def frame_lines(seconds):
    """LINECON_FRAME_STATS lines written over the next few seconds, as (fps, build ms)."""
    start = len(open(STATS).read().splitlines()) if os.path.exists(STATS) else 0
    time.sleep(seconds)
    lines = open(STATS).read().splitlines()[start:]
    parsed = []
    for line in lines:
        head = line.split(":")[0].split()
        parsed.append((int(head[0]), float(head[2])))
    return parsed


def summary(name, times, frames):
    times = sorted(times)
    p90 = times[int(len(times) * 0.9) - 1]
    fps = statistics.median(f for f, _ in frames) if frames else 0
    build = statistics.median(b for _, b in frames) if frames else 0
    line = (
        f"{name}: echo median {statistics.median(times):.0f} ms, 90th {p90:.0f} ms, "
        f"max {times[-1]:.0f} ms; {fps} frames/s, {build:.1f} ms to build each"
    )
    print(line, flush=True)
    return line


def tear_off():
    """Moves the focused tab to a new window; seconds until it is up and painted."""
    count = len(windows())
    press("Control_L", "Shift_L", "p")
    time.sleep(0.8)
    type_text("move tab to new window")
    time.sleep(0.4)
    start = time.perf_counter()
    press("Return")
    while True:
        found = windows()
        if len(found) > count:
            break
        if time.perf_counter() - start > 5:
            return None
    new = found[-1]
    # Painted: the window's middle is no longer one flat color.
    box = (new[1] + new[3] // 4, new[2] + new[4] // 4, new[3] // 2, new[4] // 2)
    while True:
        image = x11.XGetImage(display, root, *box, 0xFFFFFFFF, 2)
        if image:
            size = image.contents.bytes_per_line * image.contents.height
            data = ctypes.string_at(image.contents.data, size)
            x11.XFree(image.contents.data)
            x11.XFree(image)
            if len(set(data[i:i + 4] for i in range(0, size, 4 * 97))) > 2:
                return time.perf_counter() - start
        if time.perf_counter() - start > 5:
            return None


def main():
    global display, root
    os.makedirs(HOME, exist_ok=True)
    subprocess.Popen(["Xvfb", ":99", "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    subprocess.Popen(["openbox"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    display = x11.XOpenDisplay(None)
    root = x11.XDefaultRootWindow(display)
    serve(PORT, busy=False)
    for n in range(1, BUSY + 1):
        serve(PORT + n, busy=True)

    env = dict(os.environ, HOME=HOME, XDG_CONFIG_HOME=f"{HOME}/c", LINECON_FRAME_STATS=STATS)
    app = subprocess.Popen(["/bin/linecon"], env=env, stdout=open(f"{OUT}/app.log", "a"),
                           stderr=subprocess.STDOUT)
    time.sleep(4)
    main_window = windows()[0][0]
    place(main_window)
    idle = grab(terminal_box(main_window))
    connect(main_window, PORT)
    focus_terminal(main_window)
    sh("import", "-window", "root", f"{OUT}/one-window.png")
    if grab(terminal_box(main_window)) == idle:
        sh("import", "-window", "root", f"{OUT}/FAIL-no-session.png")
        raise AssertionError("the echo session did not open")
    report = [summary("one window", echo_times(terminal_box(main_window)), frame_lines(4))]

    tear_offs = []
    for n in range(1, BUSY + 1):
        connect(main_window, PORT + n)
        tear_offs.append(tear_off())
        time.sleep(1)
        place(main_window)
    # The echo tab is the only one left in the main window.
    focus_terminal(main_window)
    sh("import", "-window", "root", f"{OUT}/six-windows.png")
    count = len(windows())
    report.append(summary(f"{count} windows, {count - 1} busy",
                          echo_times(terminal_box(main_window)), frame_lines(4)))
    # The same windows with nothing arriving: what the windows cost on their own.
    streaming.clear()
    time.sleep(1)
    report.append(summary(f"{count} windows, all quiet",
                          echo_times(terminal_box(main_window)), frame_lines(4)))
    shown = ", ".join("none" if t is None else f"{t * 1000:.0f}" for t in tear_offs)
    line = f"tear-off to first painted frame (ms): {shown}"
    print(line, flush=True)
    report.append(line)
    app.terminate()
    open(f"{OUT}/measure.txt", "w").write("\n".join(report) + "\n")
    late = [t for t in tear_offs if t is None or t >= 0.5]
    sys.exit(1 if late or count != BUSY + 1 else 0)


main()
