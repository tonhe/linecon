"""Checks the menu row on Windows in the real window: every shortcut it shows, and that the main
shortcuts run once.

The shortcuts come from crates/linecon/src/app/menus.rs, the one list the app itself reads, so a
menu that drifts from it fails here with both texts. The menu row is drawn by the app, so its
titles and items are read as buttons through UI Automation. Each item's screen reader name is
its label followed by its shortcut, the way the row shows it. Steps, exit codes and settings
are in steps.py.

Usage: python windows_menus.py path\\to\\linecon.exe [screenshot.png]
Needs: pip install pywinauto
"""
import ctypes
import ctypes.wintypes as w
import os
import re
import shutil
import sys
import tempfile
import time

import steps as steps_module
from steps import Unusable

MENUS_RS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "linecon",
                        "src", "app", "menus.rs")

# One menu item with a shortcut, as menus.rs writes it: label, chord kind, key, command.
ENTRY = re.compile(r'item\(\s*"([^"]+)",\s*Some\(Chord::(\w+)\("([^"]+)"\)\),\s*Command::(\w+)')

# Each menu's title, in the order menus.rs adds them.
COLUMN = re.compile(r'columns\.push\(\(\s*"([^"]+)"')

# Only the native macOS menu has this column.
MAC_ONLY = {"linecon0"}

run = {"home": None, "pid": None}


def expected():
    """Every menu title, and every item with a shortcut: (label, kind, key, command)."""
    with open(MENUS_RS, encoding="utf-8") as f:
        source = f.read()
    titles = [t for t in COLUMN.findall(source) if t not in MAC_ONLY]
    entries = ENTRY.findall(source)
    if not titles or not entries:
        raise RuntimeError(f"no menus found in {MENUS_RS}; has its layout changed?")
    return titles, entries


def windows_text(kind, key):
    """The shortcut as the row shows it on Windows, the way Chord::text spells it."""
    key = {"Plus": "+", "Minus": "-"}.get(key, key)
    if kind == "Command":
        return f"Ctrl+Shift+{key}"
    if kind == "Ctrl":
        return f"Ctrl+{key}"
    if kind == "Alt":
        return f"Alt+{key.removeprefix('Arrow')}"
    if kind == "AltShift":
        return f"Alt+Shift+{key.removeprefix('Arrow')}"
    if kind == "CommandAlt":
        return f"Ctrl+Shift+Alt+{key.removeprefix('Arrow')}"
    if kind == "CommandShift":
        return f"Ctrl+Shift+Alt+{key}"
    raise RuntimeError(f"menus.rs has a chord kind this check does not know: {kind}")


def foreground_pid():
    user = ctypes.WinDLL("user32")
    user.GetForegroundWindow.restype = w.HWND
    hwnd = user.GetForegroundWindow()
    pid = w.DWORD()
    user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    title = ctypes.create_unicode_buffer(256)
    user.GetWindowTextW(hwnd, title, 256)
    return pid.value, title.value


def in_front(window, pid):
    """Brings the window forward. Exits 2 if something else, such as a system dialog, stays there."""
    window.set_focus()
    time.sleep(0.5)
    front, title = foreground_pid()
    if front != pid:
        raise Unusable(f"the window {title!r} of process {front} stays in front of the app, "
                       "so keys and clicks would go to it")


def buttons(window):
    """Every button in the window: {name: enabled}."""
    found = {}
    for e in window.descendants(control_type="Button"):
        try:
            name = e.window_text()
            if name:
                found.setdefault(name, e.is_enabled())
        except Exception:
            continue
    return found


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


def focused():
    """The element holding the keyboard: (control type, name)."""
    from pywinauto.uia_defines import IUIA
    from pywinauto.uia_element_info import UIAElementInfo
    try:
        info = UIAElementInfo(IUIA().iuia.GetFocusedElement())
        return info.control_type or "", info.name or ""
    except Exception:
        return "", ""


def open_menu(window, keyboard, title):
    """Clicks a menu title and returns the buttons that appeared: {name: enabled}."""
    from pywinauto import mouse

    before = buttons(window)
    # The app opens the menu under the pointer as it last saw it. A click that jumps the pointer
    # and presses at once can arrive before the move, and open the menu clicked last time, so
    # move onto the title and let the app see it there before pressing.
    centre = window.child_window(title=title, control_type="Button", found_index=0).rectangle().mid_point()
    mouse.move(coords=(centre.x, centre.y))
    time.sleep(0.3)
    mouse.click(coords=(centre.x, centre.y))
    # The menu's items appear together; wait for them, and for one more reading to agree.
    end = time.time() + 8
    items, same = {}, 0
    while time.time() < end and same < 2:
        time.sleep(0.2)
        now = {name: on for name, on in buttons(window).items() if name not in before}
        same = same + 1 if now and now == items else 1
        items = now
    keyboard.send_keys("{ESC}")
    time.sleep(0.5)
    return items


def run_once(binary, steps):
    if sys.platform != "win32":
        raise Unusable("this check needs Windows")
    try:
        from pywinauto import Application, keyboard
    except ImportError:
        raise Unusable("pywinauto is not installed") from None
    titles, entries = expected()

    home = tempfile.mkdtemp(prefix="linecon-menus-")
    run["home"] = home
    exe = os.path.join(home, "linecon.exe")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()

    app = Application(backend="uia").start(exe, timeout=30, wait_for_idle=False)
    run["pid"] = app.process
    try:
        window = app.window(title="linecon0")
        window.wait("visible ready", timeout=60)
        steps.check("the window opens", True, "the main window", "")
        in_front(window, app.process)

        # Open each menu once and keep every item it shows.
        items, menus = {}, {}
        for title in titles:
            found = window.child_window(title=title, control_type="Button", found_index=0).exists(timeout=10)
            steps.check(f"the menu row has {title}", found, f"a {title!r} button", "none")
            shown = open_menu(window, keyboard, title)
            steps.check(f"the {title} menu opens", bool(shown), "its items", "nothing new appeared")
            menus[title] = sorted(shown)
            for name, enabled in shown.items():
                items.setdefault(name, (title, enabled))

        for label, kind, key, _ in entries:
            text = windows_text(kind, key)
            want = f"{label} {text}"
            if want in items:
                seen = f"{want!r} in {items[want][0]}"
            else:
                near = [name for name in items if name.startswith(label)]
                seen = f"found {near}" if near else f"no item named {label!r}"
                if not near:
                    for title, names in menus.items():
                        print(f"     the {title} menu showed {names}")
                    menus = {}
            steps.check(f"the menu shows {label}'s shortcut", want in items,
                        f"{label} with {text} (menus.rs {kind}({key!r}))", seen)

        # New Tab opens the picker. Pressed once it is open; a second run would close it again.
        in_front(window, app.process)
        before = texts(window).count("New tab")
        keyboard.send_keys("^+t")
        time.sleep(1.5)
        after = texts(window).count("New tab")
        steps.check("Ctrl+Shift+T opens the new tab picker once", after == before + 1,
                    f"{before + 1} 'New tab' texts", f"{after}")
        keyboard.send_keys("{ESC}")
        time.sleep(1)

        # Find or Connect puts the keyboard in its field. A second run would close it.
        keyboard.send_keys("^+k")
        time.sleep(1.5)
        kind, name = focused()
        steps.check("Ctrl+Shift+K opens the finder once, with the keyboard in it", kind == "Edit",
                    "an Edit field with the keyboard", f"{kind or 'nothing'} {name!r}")
        keyboard.send_keys("{ESC}")
        time.sleep(1)

        # Session Settings opens the settings once. With no session they are the global ones,
        # in a sheet with one "Close settings" button; a second press would close it again.
        before = texts(window).count("Close settings")
        keyboard.send_keys("^+i")
        time.sleep(1.5)
        after = texts(window).count("Close settings")
        steps.check("Ctrl+Shift+I opens Session Settings once", before == 0 and after == 1,
                    "one 'Close settings' button", f"{before} before, {after} after")
        keyboard.send_keys("{ESC}")
        time.sleep(1)

        # The Session Manager opens with the keyboard in its search. With a GPU it is a window of
        # its own, and the search is only there to find if that window has an accessibility tree
        # (the eframe patch in vendor/eframe). The window drawn by the processor, which CI runners
        # get, shows it inside the main window instead, so there this checks only the embedded one.
        keyboard.send_keys("^+o")
        end = time.time() + 10
        kind, name = focused()
        while (kind, name) != ("Edit", "Search sessions") and time.time() < end:
            time.sleep(0.5)
            kind, name = focused()
        steps.check("Ctrl+Shift+O opens the Session Manager with the keyboard in its search",
                    (kind, name) == ("Edit", "Search sessions"),
                    "the Edit field 'Search sessions'", f"{kind or 'nothing'} {name!r}")
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
    finally:
        app.kill()
        for _ in range(20):
            shutil.rmtree(home, ignore_errors=True)
            if not os.path.exists(home):
                break
            time.sleep(0.25)


def leftovers():
    left = []
    if run["home"] and os.path.exists(run["home"]):
        left.append(f"the portable copy at {run['home']}")
    if run["pid"]:
        kernel = ctypes.WinDLL("kernel32")
        kernel.OpenProcess.restype = w.HANDLE
        handle = kernel.OpenProcess(0x1000, False, run["pid"])  # PROCESS_QUERY_LIMITED_INFORMATION
        if handle:
            code = w.DWORD()
            kernel.GetExitCodeProcess(handle, ctypes.byref(code))
            kernel.CloseHandle(handle)
            if code.value == 259:  # STILL_ACTIVE
                left.append(f"linecon process {run['pid']}")
    return left


if __name__ == "__main__":
    sys.exit(steps_module.main(run_once, leftovers))
