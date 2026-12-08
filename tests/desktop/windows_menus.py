"""Checks the menu row on Windows in the real window: every shortcut it shows, that the main
shortcuts run once, and that the check marks follow what they mark.

The shortcuts come from crates/linecon/src/app/menus.rs, the one list the app itself reads, so a
menu that drifts from it fails here with both texts. The menu row is drawn by the app, so its
titles and items are read as buttons through UI Automation. Each item's screen reader name is
its label followed by its shortcut, the way the row shows it, and its check mark is its toggle
state. Steps, exit codes and settings are in steps.py.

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
from fake_device import FakeDevice
from steps import Unusable

MENUS_RS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "linecon",
                        "src", "app", "menus.rs")

# One menu item with a shortcut, as menus.rs writes it: label, chord kind, key, command.
ENTRY = re.compile(r'item\(\s*"([^"]+)",\s*Some\(Chord::(\w+)\("([^"]+)"\)\),\s*Command::(\w+)')

# Every menu item, with or without a shortcut: label, chord kind, key, command.
ITEM = re.compile(r'item\(\s*"([^"]+)",\s*(?:None|Some\(Chord::(\w+)\("([^"]+)"\)\)),\s*Command::(\w+)')

# The commands menu_enabled in menus.rs greys out when no session is open.
NEEDS_SESSION = {"Reconnect", "SendBreak", "ToggleLogging", "OpenCurrentLog", "SplitRight",
                 "SplitDown", "NextPane", "PreviousPane", "Search", "ClosePane", "ToggleFiles", "Copy", "SelectAll",
                 "FocusFiles", "ClearScrollback", "ClearScreenAndScrollback", "ResetTerminal",
                 # These need more than one session, but none still means greyed out: moving a
                 # pane needs two in the tab, and this check's fresh home has no layout to reopen
                 # and no closed tab.
                 "MovePaneToNewTab", "ReopenLastSessions", "ReopenClosedTab", "NextTab", "PreviousTab",
                 "Disconnect",
                 # Text size is the focused pane's.
                 "BiggerText", "SmallerText", "ResetTextSize"}

# Commands whose state hangs on more than a session: the sidebar and the window count.
OTHER_STATE = {"ToggleSidebar", "FocusSidebar", "MoveTabToNewWindow"}

# Each menu's title, in the order menus.rs adds them.
COLUMN = re.compile(r'columns\.push\(\(\s*"([^"]+)"')

# Only the native macOS menu has this column.
MAC_ONLY = {"linecon0"}

# Labels menus.rs uses on macOS only: the Cmd+, item there is Settings…, here Global settings….
MAC_LABELS = {"Settings…"}

run = {"home": None, "pid": None}


def expected():
    """Every menu title, and every item with a shortcut: (label, kind, key, command)."""
    with open(MENUS_RS, encoding="utf-8") as f:
        source = f.read()
    titles = [t for t in COLUMN.findall(source) if t not in MAC_ONLY]
    entries = [e for e in ENTRY.findall(source) if e[0] not in MAC_LABELS]
    if not titles or not entries:
        raise RuntimeError(f"no menus found in {MENUS_RS}; has its layout changed?")
    return titles, entries


def all_items():
    """Every menu item as the row names it, with its command: [(name, command)]."""
    with open(MENUS_RS, encoding="utf-8") as f:
        source = f.read()
    found = []
    for label, kind, key, command in ITEM.findall(source):
        if label in MAC_LABELS:
            continue
        name = f"{label} {windows_text(kind, key)}" if kind else label
        found.append((name, command))
    if not found:
        raise RuntimeError(f"no menu items found in {MENUS_RS}; has its layout changed?")
    return found


def windows_text(kind, key):
    """The shortcut as the row shows it on Windows, the way Chord::text spells it."""
    key = {"Plus": "+", "Minus": "-"}.get(key, key)
    if kind == "Command":
        return f"Ctrl+Shift+{key}"
    if kind == "Ctrl":
        return f"Ctrl+{key}"
    if kind == "CtrlShift":
        return f"Ctrl+Shift+{key}"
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


def placed_buttons(window):
    """Every named button in the window: {(name, place): (enabled, element)}. Keyed by place
    too, so a menu item stays apart from a sidebar row or tab with the same name (a window
    named after its session, say)."""
    found = {}
    for e in window.descendants(control_type="Button"):
        try:
            name = e.window_text()
            if name:
                r = e.rectangle()
                found.setdefault((name, (r.left, r.top, r.right, r.bottom)), (e.is_enabled(), e))
        except Exception:
            continue
    return found


def appeared(window, before):
    """The buttons that are new since before (a placed_buttons reading), in screen order:
    [(name, enabled, element)]."""
    now = placed_buttons(window)
    new = [(key, value) for key, value in now.items() if key not in before]
    new.sort(key=lambda kv: (kv[0][1][1], kv[0][1][0]))
    return [(name, on, e) for (name, _), (on, e) in new]


def marked(element):
    """Whether a menu item shows its check mark, read from its UI Automation toggle state.
    None when the item has no toggle state at all."""
    try:
        return element.iface_toggle.CurrentToggleState == 1  # ToggleState_On
    except Exception:
        return None


def state(window, keyboard, title, label):
    """(enabled, marked) for one item of one menu, or None when the menu has no such item. The
    item's name is its label, followed by its shortcut when it has one."""
    before = placed_buttons(window)
    press(window.child_window(title=title, control_type="Button", found_index=0))
    end = time.time() + 5
    seen, last = None, ()
    while time.time() < end and (seen is None or seen != last):
        time.sleep(0.3)
        last = seen
        seen = None
        for name, on, e in appeared(window, before):
            if name == label or name.startswith(label + " "):
                seen = (on, marked(e))
                break
    keyboard.send_keys("{ESC}")
    time.sleep(0.5)
    return seen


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


def press(element):
    """Clicks the middle of an element. The app acts on the pointer as it last saw it, and a
    click that jumps the pointer and presses at once can arrive before the move, landing where
    the pointer was. So move onto the element and let the app see it there before pressing."""
    from pywinauto import mouse
    centre = element.rectangle().mid_point()
    mouse.move(coords=(centre.x, centre.y))
    time.sleep(0.3)
    mouse.click(coords=(centre.x, centre.y))


def open_menu(window, keyboard, title):
    """Clicks a menu title and returns the buttons that appeared: {name: enabled}."""
    before = placed_buttons(window)
    press(window.child_window(title=title, control_type="Button", found_index=0))
    # The menu's items appear together; wait for them, and for one more reading to agree.
    end = time.time() + 8
    items, same = {}, 0
    while time.time() < end and same < 2:
        time.sleep(0.2)
        now = {}
        for name, on, _ in appeared(window, before):
            now.setdefault(name, on)
        same = same + 1 if now and now == items else 1
        items = now
    keyboard.send_keys("{ESC}")
    time.sleep(0.5)
    return items


def click_item(window, keyboard, title, name):
    """Opens a menu and clicks one of its items. Returns False, with the menu closed, if the
    item is not there."""
    press(window.child_window(title=title, control_type="Button", found_index=0))
    item = window.child_window(title=name, control_type="Button", found_index=0)
    if not item.exists(timeout=5):
        keyboard.send_keys("{ESC}")
        time.sleep(0.5)
        return False
    press(item)
    time.sleep(1.5)
    return True


def top_windows(pid):
    """The app's visible top-level windows: [title]."""
    from pywinauto import Desktop
    titles = []
    for w in Desktop(backend="uia").windows(process=pid):
        try:
            if w.is_visible():
                titles.append(w.window_text())
        except Exception:
            continue
    return titles


def other_title(pid, main):
    """The title of the app's visible window that is not the main one."""
    from pywinauto import Desktop
    for w in Desktop(backend="uia").windows(process=pid):
        try:
            if w.is_visible() and w.handle != main:
                return w.window_text()
        except Exception:
            continue
    return ""


def wait_for(read, wanted, timeout=10):
    """Reads until the value is the wanted one or the time is up. Returns the last value."""
    end = time.time() + timeout
    seen = read()
    while seen != wanted and time.time() < end:
        time.sleep(0.3)
        seen = read()
    return seen


def quick_connect(window, keyboard, device):
    """Opens a raw session to the fake device in a new tab, through Find or Connect."""
    window.set_focus()
    time.sleep(0.5)
    keyboard.send_keys("^+k")
    # Type only once the finder's field has the keyboard. A slow frame (the GPU path draws in
    # software on a machine without one) can keep it from taking the keyboard for a while, and
    # keys typed before then are lost.
    if wait_for(lambda: focused()[0], "Edit") != "Edit":
        print("     the finder's field did not take the keyboard within 10 s", flush=True)
        return False
    keyboard.send_keys(f"raw://127.0.0.1:{device.port}" + "{ENTER}", pause=0.03)
    return device.connected.wait(20)


def sidebar_marks(app, window, keyboard, steps):
    """Scenarios 1.1 and 1.6 as mac_menus.py checks them: the Sidebar mark follows the sidebar,
    and the two Sessions in ... items carry one mark between them. Run on the GPU path, where
    the sessions window is a window of its own and does not cover the menu row."""
    pid = app.process
    seen = state(window, keyboard, "View", "Sidebar")
    steps.check("Sidebar is marked while the sidebar is open", seen == (True, True),
                "enabled and marked", f"(enabled, marked) {seen}")
    keyboard.send_keys("^+b")
    time.sleep(1)
    seen = wait_for(lambda: state(window, keyboard, "View", "Sidebar"), (True, False))
    steps.check("Ctrl+Shift+B hides the sidebar and clears the Sidebar mark", seen == (True, False),
                "enabled, not marked", f"(enabled, marked) {seen}")
    keyboard.send_keys("^+b")
    time.sleep(1)
    seen = wait_for(lambda: state(window, keyboard, "View", "Sidebar"), (True, True))
    steps.check("Ctrl+Shift+B shows the sidebar and marks Sidebar again", seen == (True, True),
                "enabled and marked", f"(enabled, marked) {seen}")

    places = ("Sessions in Sidebar", "Sessions in Separate Window")

    def marks():
        found = [state(window, keyboard, "View", label) for label in places]
        return tuple(None if f is None else f[1] for f in found)

    seen = marks()
    steps.check("the sessions start in the sidebar, marked there only", seen == (True, False),
                "(Sidebar, Separate Window) marked (True, False)", f"{seen}")
    clicked = click_item(window, keyboard, "View", places[1])
    steps.check(f"View > {places[1]} can be clicked", clicked, "the item", "not found")
    # The sessions window comes to the front; the menu row is in the main one.
    in_front(window, pid)
    seen = wait_for(marks, (False, True))
    steps.check("View > Sessions in Separate Window moves the mark to it alone", seen == (False, True),
                "(Sidebar, Separate Window) marked (False, True)", f"{seen}")
    # With the sessions in their own window there is no sidebar to show or focus.
    for label in ("Sidebar", "Focus Sidebar"):
        seen = state(window, keyboard, "View", label)
        steps.check(f"with the sessions in their own window, {label} is disabled",
                    seen is not None and seen[0] is False, "disabled", f"(enabled, marked) {seen}")
    clicked = click_item(window, keyboard, "View", places[0])
    steps.check(f"View > {places[0]} can be clicked", clicked, "the item", "not found")
    in_front(window, pid)
    seen = wait_for(marks, (True, False))
    steps.check("View > Sessions in Sidebar moves the mark back to it alone", seen == (True, False),
                "(Sidebar, Separate Window) marked (True, False)", f"{seen}")
    seen = state(window, keyboard, "View", "Focus Sidebar")
    steps.check("with the sessions back in the sidebar, Focus Sidebar is enabled",
                seen is not None and seen[0] is True, "enabled", f"(enabled, marked) {seen}")


def log_marks(window, keyboard, steps):
    """Scenario 1.5: the Log Session mark follows logging on the focused session. Logging is on
    by default, but the check only needs the mark to follow each change."""
    first = state(window, keyboard, "Session", "Log Session")
    steps.check("Session > Log Session is enabled and has a mark state",
                first is not None and first[0] is True and first[1] is not None,
                "enabled, marked or not", f"(enabled, marked) {first}")
    if first is None or first[1] is None:
        return
    for turn in (not first[1], first[1]):
        clicked = click_item(window, keyboard, "Session", "Log Session")
        steps.check("Session > Log Session can be clicked", clicked, "the item", "not found")
        seen = wait_for(lambda: state(window, keyboard, "Session", "Log Session"), (True, turn))
        steps.check(f"Session > Log Session turns logging {'on' if turn else 'off'} and the mark follows",
                    seen == (True, turn), f"enabled, {'marked' if turn else 'not marked'}",
                    f"(enabled, marked) {seen}")


def with_sessions(app, window, keyboard, devices, steps):
    """Two tabs: one moves to a window of its own, and the menu row moves the other after it
    (scenario 2.3). The menu row acts on the main window, so its Window menu lists the other
    window by name, and choosing it moves the main window's tab there."""
    pid = app.process
    for n, device in enumerate(devices, 1):
        ok = quick_connect(window, keyboard, device)
        steps.check(f"raw session {n} connects", ok, f"a connection to port {device.port}", "none")
        if not ok:
            return
    time.sleep(2)
    in_front(window, pid)

    shown = open_menu(window, keyboard, "Session")
    reconnect = next((on for name, on in shown.items() if name.startswith("Reconnect")), None)
    steps.check("with a session, Session > Reconnect is enabled", reconnect is True,
                "enabled", f"{reconnect}")
    log_marks(window, keyboard, steps)

    seen = top_windows(pid)
    steps.check("one window before the move", len(seen) == 1, "1 window", f"{seen}")
    shown = open_menu(window, keyboard, "Window")
    steps.check("with one window, Window has no Move Tab to Window",
                "Move Tab to Window" not in shown, "no such entry", f"{sorted(shown)}")
    tear = shown.get("Move Tab to New Window")
    steps.check("with two tabs, Window > Move Tab to New Window is enabled", tear is True,
                "enabled", f"{tear} (disabled means the app drew without a GPU, where tabs "
                "cannot tear off)" if tear is False else f"{tear}")
    if tear is not True:
        return

    clicked = click_item(window, keyboard, "Window", "Move Tab to New Window")
    steps.check("Move Tab to New Window can be clicked", clicked, "the item", "not found")
    seen = wait_for(lambda: len(top_windows(pid)), 2)
    titles = top_windows(pid)
    steps.check("Move Tab to New Window makes a second window", seen == 2, "2 windows", f"{titles}")
    if seen != 2:
        return
    other = other_title(pid, window.handle)
    name = other.removesuffix(" - linecon0")

    # The new window comes to the front; the menu row is in the main one.
    in_front(window, pid)
    press(window.child_window(title="Window", control_type="Button", found_index=0))
    sub = window.child_window(title="Move Tab to Window", control_type="Button", found_index=0)
    listed = sub.exists(timeout=5)
    steps.check("with two windows, Window has Move Tab to Window", listed, "the entry", "none")
    if not listed:
        keyboard.send_keys("{ESC}")
        return
    # The other window is named after its session, so a sidebar row or tab can carry the same
    # name: look for the buttons that appear, by place as well as name, and press that one.
    before = placed_buttons(window)
    press(sub)
    end = time.time() + 5
    targets = []
    while time.time() < end and not targets:
        time.sleep(0.3)
        targets = appeared(window, before)
    listed = [n for n, _, _ in targets]
    steps.check("Move Tab to Window lists the other window by name", listed == [name],
                f"[{name!r}], from its title {other!r}", f"{listed}")
    if listed != [name]:
        keyboard.send_keys("{ESC}")
        time.sleep(0.5)
        keyboard.send_keys("{ESC}")
        return
    press(targets[0][2])
    time.sleep(1.5)

    # The main window is left with no tab: its session items grey out and it has nothing to
    # move. The other window holds both tabs, so it stays.
    in_front(window, pid)
    shown = open_menu(window, keyboard, "Session")
    reconnect = next((on for n, on in shown.items() if n.startswith("Reconnect")), None)
    steps.check("choosing it moves the main window's tab away", reconnect is False,
                "Session > Reconnect disabled in the emptied main window", f"{reconnect}")
    shown = open_menu(window, keyboard, "Window")
    steps.check("the emptied main window has nothing to move", "Move Tab to Window" not in shown,
                "no Move Tab to Window", f"{sorted(shown)}")
    titles = top_windows(pid)
    steps.check("the other window stays open with the tabs", len(titles) == 2,
                "2 windows", f"{titles}")
    steps.check("the moved sessions stay connected", not any(d.closed.is_set() for d in devices),
                "both connections open", "one closed")


ASKS = "Close .*The session is connected.*"


def answer(window, steps, what, button, question=ASKS):
    """Waits for a close question, then presses one of its buttons. Only buttons at or below
    the question count, so the title bar's own Close is never pressed."""
    shown = window.child_window(title_re=question)
    asked = shown.exists(timeout=10)
    steps.check(f"{what} asks first", asked, f"a question matching {question!r}",
                f"window texts {texts(window)[:40]}")
    if not asked:
        return False
    top = shown.rectangle().top
    found = [b for b in window.descendants(control_type="Button", title=button)
             if b.rectangle().top >= top]
    steps.check(f"the question has a {button} button", bool(found), f"a {button!r} button",
                f"buttons {sorted({n for n, _ in placed_buttons(window)})}")
    if not found:
        return False
    press(found[0])
    gone = wait_for(lambda: shown.exists(timeout=0), False, timeout=10) is False
    steps.check(f"{button} puts the question away", gone, "the question gone", "still on screen")
    return gone


def confirmations(app, window, keyboard, device, steps):
    """Scenarios 5.1 and 5.2 with one connected raw session. The key script already checks
    that confirming Ctrl+Shift+W closes a tab; this adds Cancel, a split pane and Quit."""
    ok = quick_connect(window, keyboard, device)
    steps.check("a raw session connects", ok, f"a connection to port {device.port}", "none")
    if not ok:
        return
    time.sleep(2)
    in_front(window, app.process)

    keyboard.send_keys("^+w")
    if not answer(window, steps, "Ctrl+Shift+W on a connected session", "Cancel"):
        return
    time.sleep(1)
    steps.check("Cancel keeps the session connected", not device.closed.is_set(),
                "the connection open", "closed")

    # A split pane opens a second connection to the same device. Closing it asks the same way.
    keyboard.send_keys("^+d")
    seen = wait_for(lambda: len(device.others), 1, timeout=20)
    steps.check("Ctrl+Shift+D splits the pane and connects it", seen == 1, "a second connection",
                f"{seen}")
    if seen != 1:
        return
    pane = device.others[0]
    time.sleep(1.5)
    keyboard.send_keys("^+w")
    if not answer(window, steps, "Ctrl+Shift+W on a connected split pane", "Cancel"):
        return
    time.sleep(1)
    steps.check("Cancel keeps the split pane connected",
                not pane.is_set() and not device.closed.is_set(), "both panes' connections open",
                f"pane closed {pane.is_set()}, other closed {device.closed.is_set()}")
    keyboard.send_keys("^+w")
    if not answer(window, steps, "Ctrl+Shift+W on the split pane again", "Close"):
        return
    steps.check("Close ends the split pane's connection", pane.wait(10), "that connection closed",
                "still open")
    time.sleep(1)
    steps.check("the other pane stays connected", not device.closed.is_set(), "its connection open",
                "closed")

    # Quit from the menu row.
    in_front(window, app.process)
    quit_name = next(n for n, c in all_items() if c == "Quit")  # the row names its shortcut
    clicked = click_item(window, keyboard, "File", quit_name)
    steps.check("File > Quit can be clicked", clicked, "the item", "not found")
    if not clicked:
        return
    if not answer(window, steps, "File > Quit with a connected session", "Cancel",
                  question="Quit linecon0\\?.*"):
        return
    time.sleep(2)
    steps.check("Cancel leaves the app running", app.is_process_running(), "the program running",
                "it exited")
    steps.check("and the session connected", not device.closed.is_set(), "its connection open",
                "closed")


def start(exe):
    from pywinauto import Application
    app = Application(backend="uia").start(exe, timeout=30, wait_for_idle=False)
    run["pid"] = app.process
    # The title follows the active session ("name - linecon0"), so hold the window by handle.
    found = app.window(title_re="(.* - )?linecon0$")
    found.wait("visible ready", timeout=60)
    return app, app.window(handle=found.handle)


def run_once(binary, steps):
    if sys.platform != "win32":
        raise Unusable("this check needs Windows")
    try:
        from pywinauto import keyboard
    except ImportError:
        raise Unusable("pywinauto is not installed") from None
    titles, entries = expected()

    home = tempfile.mkdtemp(prefix="linecon-menus-")
    run["home"] = home
    exe = os.path.join(home, "linecon.exe")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()

    app, window = start(exe)
    try:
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

        # With no session, what needs one is greyed and the rest is not (scenario 2.1).
        for name, command in all_items():
            if name not in items or command in OTHER_STATE:
                continue
            title, enabled = items[name]
            if command in NEEDS_SESSION:
                steps.check(f"with no session, {title} > {name} is disabled", not enabled,
                            "disabled", "enabled")
            else:
                steps.check(f"with no session, {title} > {name} is enabled", enabled,
                            "enabled", "disabled")
        missing = [n for n, c in all_items() if c in NEEDS_SESSION and n not in items]
        steps.check("the menu row shows every item that needs a session", not missing,
                    "all of them", f"missing {missing}")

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
    finally:
        app.kill()

    # A second start, with sessions open. Without a GPU the app draws one window only, so this
    # start asks for the GPU path, which Windows can run in software.
    devices = [FakeDevice(), FakeDevice()]
    os.environ["LINECON_RENDERER"] = "wgpu"
    try:
        app, window = start(exe)
    finally:
        del os.environ["LINECON_RENDERER"]
    try:
        in_front(window, app.process)
        sidebar_marks(app, window, keyboard, steps)
        in_front(window, app.process)
        with_sessions(app, window, keyboard, devices, steps)
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
    finally:
        app.kill()

    # A third start for the close and quit questions, on one window with one session.
    app, window = start(exe)
    try:
        in_front(window, app.process)
        confirmations(app, window, keyboard, FakeDevice(), steps)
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
