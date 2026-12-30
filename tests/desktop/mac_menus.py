"""Checks the native menu bar on macOS in the real window: every shortcut it shows, that the
main shortcuts run once, which items are greyed out and marked, that a tab moves between
windows from the Window menu, and that closing a connected tab or pane, or quitting, asks first.

The shortcuts come from crates/linecon/src/app/menus.rs, the one list the app itself reads, so a
menu that drifts from it fails here with both texts. Menus are read and driven through System
Events, so the shell running this needs Accessibility access, which GitHub's macOS runners grant.
Steps, exit codes and settings are in steps.py. It also checks the items macOS programs share:
Settings… in the app menu, Minimize, Zoom, Bring All to Front and the window list in Window, and
Enter Full Screen in View.

Usage: python3 mac_menus.py path/to/linecon [screenshot.png]
"""
import glob
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import steps as steps_module
from fake_device import FakeDevice
from mac_dialogs import (USER_SETTINGS, Missing, Window, chord, code, connect, events, get_clipboard,
                         set_clipboard)
from steps import Failed, Unusable, screenshot

ESCAPE = 53

# What needs an open session, by menu and label: greyed out with none (menu_enabled in
# menus.rs). Written out here, not read from the app, so a change to it fails this check.
NEEDS_SESSION = [
    ("File", "Close Pane"), ("Edit", "Find…"), ("View", "File Browser"),
    ("Session", "Reconnect"), ("Session", "Disconnect"), ("Session", "Send Break"), ("Session", "Log Session"),
    ("Session", "Open Current Log"), ("Session", "Split Right"), ("Session", "Split Down"),
    ("Session", "Next Pane"), ("Session", "Previous Pane"),
    ("View", "Bigger Text"), ("View", "Smaller Text"), ("View", "Reset Text Size"),
    ("Edit", "Copy"), ("Edit", "Select All"), ("Edit", "Reset Terminal"), ("Session", "Next Tab"), ("Session", "Previous Tab"),
]

# What works with no session at all, so a menu greyed out whole fails too.
ALWAYS = [("File", "New Tab"), ("File", "Find or Connect…"), ("Session", "Open Log Folder"),
          ("View", "Session Manager")]

MARK = "✓"

# The stock items every Mac program has, by menu and label, with the key and the modifiers it
# may carry (as in MODIFIERS: 0 is Command alone, 4 is Control+Command), or None. AppKit picks
# Enter Full Screen's key itself: Control+Command+F, or Fn+F (24: Fn, no Command) on Macs that
# have the Globe key shortcut. The app menu goes by the program's name, so it is None here.
STOCK = [(None, "Settings…", ",", {"0"}), ("Window", "Minimize", "M", {"0"}),
         ("Window", "Zoom", None, None), ("Window", "Bring All to Front", None, None),
         ("View", "Enter Full Screen", "F", {"4", "24"})]

MENUS_RS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "linecon",
                        "src", "app", "menus.rs")

# One menu item with a shortcut, as menus.rs writes it: label, chord kind, key, command.
ENTRY = re.compile(r'item\(\s*"([^"]+)",\s*Some\(Chord::(\w+)\("([^"]+)"\)\),\s*Command::(\w+)')

# Keys that are not one printable character: the character AppKit reports, and the key code.
NAMED = {"Tab": ("\t", 48), "ArrowRight": ("", 124), "ArrowLeft": ("", 123),
         "ArrowDown": ("", 125), "ArrowUp": ("", 126),
         "PageUp": ("\uf72c", 116), "PageDown": ("\uf72d", 121),
         "Plus": ("=", 24), "Minus": ("-", 27)}

# AXMenuItemCmdModifiers: 0 is Command alone; 1 Shift, 2 Option, 4 Control, 8 no Command.
MODIFIERS = {"Command": 0, "Ctrl": 4 | 8, "CtrlShift": 1 | 4 | 8, "Alt": 2 | 8,
             "AltShift": 1 | 2 | 8, "CommandAlt": 2, "CommandShift": 1}

# The commands whose keys the window keeps (window_handles_keys in menus.rs): their menu items
# name the shortcut in the label and claim no key.
HANDLED = re.compile(r"fn window_handles_keys\(.*?matches!\(command,([^)]*)\)", re.S)

SYMBOLS = {"Command": "⌘", "Ctrl": "⌃", "CtrlShift": "⌃⇧", "Alt": "⌥", "AltShift": "⌥⇧",
           "CommandAlt": "⌘⌥", "CommandShift": "⌘⇧"}

MENU_ITEMS = """
set US to ASCII character 31
set RS to ASCII character 30
on attr(e, n)
  tell application "System Events"
    try
      set v to value of attribute n of e
      if v is missing value then return ""
      return v as text
    on error
      return ""
    end try
  end tell
end attr
tell application "System Events"
  set p to first process whose unix id is %d
  set out to ""
  repeat with bar_item in menu bar items of menu bar 1 of p
    set menu_title to name of bar_item
    try
      set entries to menu items of menu 1 of bar_item
    on error
      set entries to {}
    end try
    repeat with e in entries
      set n to name of e
      if n is not missing value then
        set out to out & menu_title & US & n & US & my attr(e, "AXMenuItemCmdChar") & US & my attr(e, "AXMenuItemCmdModifiers") & US & my attr(e, "AXMenuItemCmdVirtualKey") & US & ((enabled of e) as text) & US & my attr(e, "AXMenuItemMarkChar") & RS
      end if
    end repeat
  end repeat
  return out
end tell
"""

FOCUSED = """
set US to ASCII character 31
tell application "System Events"
  try
    set f to value of attribute "AXFocusedUIElement" of (first process whose unix id is %d)
  on error
    return ""
  end try
  set r to ""
  set d to ""
  set v to ""
  try
    set r to role of f
  end try
  try
    set t to value of attribute "AXTitle" of f
    if t is not missing value then set d to t as text
  end try
  try
    set v to value of f as text
  end try
  return r & US & d & US & v
end tell
"""

FOCUSED_WINDOW = """
tell application "System Events"
  try
    return title of (value of attribute "AXFocusedWindow" of (first process whose unix id is %d))
  on error
    return ""
  end try
end tell
"""

FRONT = 'tell application "System Events" to return name of first process whose frontmost is true'

run = {}


def osascript(source):
    # A program held in the debugger never answers, so no script may wait for ever.
    done = subprocess.run(["osascript", "-e", source], capture_output=True, text=True, timeout=60)
    if done.returncode != 0:
        # -1719: no such menu or window. -1728: "Can't get" it by name, which is also what
        # System Events says while a window is mid-minimize. Both mean "not there (yet)".
        if "-1719" in done.stderr or "-1728" in done.stderr:
            raise Missing(done.stderr.strip()[:300])
        if "assistive" in done.stderr or "-25211" in done.stderr:
            raise Unusable("this shell has no Accessibility access, so it cannot read the menus")
        raise RuntimeError(f"System Events refused a script: {done.stderr.strip()[:300]}")
    return done.stdout.rstrip("\n")


def read_menus():
    """Every menu item with a shortcut in menus.rs, (label, kind, key, command), and the
    commands whose keys the window keeps."""
    with open(MENUS_RS, encoding="utf-8") as f:
        source = f.read()
    found = ENTRY.findall(source)
    handled = HANDLED.search(source)
    if not found or not handled:
        raise RuntimeError(f"no shortcuts found in {MENUS_RS}; has its layout changed?")
    WINDOW_KEYS.update(re.findall(r"Command::(\w+)", handled.group(1)))
    for label, kind, key, command in found:
        if command in WINDOW_KEYS:
            NATIVE_NAMES[label] = label + wanted(kind, key, command)[0]
    return found


WINDOW_KEYS = set()

# The native menu's name for an item whose keys the window keeps: its label with the
# shortcut written after it, as in "Send Break (⌘J)".
NATIVE_NAMES = {}


def native(label):
    return NATIVE_NAMES.get(label, label)


def menu_items(pid):
    """Every native menu item: {label: (menu, char, modifiers, key code, enabled, mark)}."""
    items = {}
    for record in osascript(MENU_ITEMS % pid).split("\x1e"):
        fields = record.split("\x1f")
        if len(fields) == 7:
            menu, name, char, mods, vkey, enabled, mark = fields
            items.setdefault(name, (menu, char, mods, vkey, enabled == "true", mark))
    for name, item in items.items():
        MENU_OF.setdefault(name, item[0])
    return items


# Which menu each item is in, from the first full read. Reading every item takes several
# seconds, so later checks read only the item they need.
MENU_OF = {}

ONE_ITEM = """
tell application "System Events"
  set p to first process whose unix id is %d
  set e to menu item "%s" of menu 1 of menu bar item "%s" of menu bar 1 of p
  set mark to ""
  try
    set v to value of attribute "AXMenuItemMarkChar" of e
    if v is not missing value then set mark to v as text
  end try
  return ((enabled of e) as text) & (ASCII character 31) & mark
end tell
"""


SUBMENU = """
set US to ASCII character 31
tell application "System Events"
  set p to first process whose unix id is %d
  set m to menu item "%s" of menu 1 of menu bar item "%s" of menu bar 1 of p
  set out to ((enabled of m) as text)
  try
    repeat with e in menu items of menu 1 of m
      set out to out & US & (name of e)
    end repeat
  end try
  return out
end tell
"""


def submenu(pid, menu, item):
    """Whether a submenu item is enabled, and the names it lists."""
    fields = osascript(SUBMENU % (pid, item, menu)).split("\x1f")
    return fields[0] == "true", [name for name in fields[1:] if name]


def click_submenu(pid, menu, item, entry):
    events(f'click menu item "{entry}" of menu 1 of menu item "{item}" of menu 1 of menu bar item '
           f'"{menu}" of menu bar 1 of (first process whose unix id is {pid})')


def window_count(pid):
    return int(osascript(f'tell application "System Events" to return count of windows of '
                         f'(first process whose unix id is {pid})') or 0)


def check_running():
    """Fails at once when linecon has exited: nothing will show up in a program that is gone."""
    app = run.get("app")
    if app is not None and app.poll() is not None:
        raise Failed(f"FAIL linecon exited: {how_it_ended(app.returncode)}")


def how_it_ended(code):
    if code >= 0:
        return f"exit code {code}"
    try:
        return f"signal {signal.Signals(-code).name}"
    except ValueError:
        return f"signal {-code}"


def tail(path, lines=60):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return "".join(f.readlines()[-lines:]).rstrip()
    except OSError:
        return ""


def crash_reports(since):
    found = glob.glob(os.path.expanduser("~/Library/Logs/DiagnosticReports/linecon*"))
    return sorted(path for path in found if os.path.getmtime(path) >= since)


def diagnose(app, steps):
    """What a failed step says about the program, printed while it is still as the step
    left it: whether it runs, what it wrote, any crash report, and the screen."""
    code = app.poll()
    print(f"linecon (pid {app.pid}) " + ("is still running" if code is None
                                         else f"exited: {how_it_ended(code)}"), flush=True)
    screenshot(steps.shot)
    steps.shot = None
    for name, path in (("stderr", run["stderr"]), ("linecon-error.log", run["error_log"])):
        print(f"--- {name}:\n{tail(path) or '(nothing)'}", flush=True)
    reports = crash_reports(run["started"])
    # macOS writes a crash report a few seconds after the process is gone.
    end = time.time() + 30
    while not reports and code is not None and code < 0 and time.time() < end:
        time.sleep(1)
        reports = crash_reports(run["started"])
    if not reports:
        print("--- no crash report", flush=True)
    for path in reports:
        print(f"--- {path}:\n{tail(path, 400)}", flush=True)


def wait_for(read, wanted, timeout=10):
    """Reads until it gives `wanted` or the time is up, and returns the last reading."""
    end = time.time() + timeout
    while True:
        try:
            seen = read()
            gone = None
        except Missing as error:
            # The menu or window is not there yet (error -1719 or -1728): keep looking until time is up.
            check_running()
            seen, gone = None, error
        if gone is None and seen == wanted:
            return seen
        if time.time() > end:
            if gone is not None:
                # Never hand back an empty reading: a check on a falsy `wanted` would pass.
                raise Failed(f"FAIL still not there after {timeout} s, waiting for {wanted!r}: {gone}")
            return seen
        time.sleep(0.3)


def menu_names(pid, menu):
    """The names of the items in one menu, for a failure message. Never raises."""
    try:
        return osascript(
            'tell application "System Events" to return name of every menu item of menu 1 of '
            f'menu bar item "{menu}" of menu bar 1 of (first process whose unix id is {pid})')
    except (Missing, Unusable, RuntimeError) as error:
        return f"could not be read ({error})"


def window_names(pid):
    """The windows System Events sees, with whether each is minimized. Never raises."""
    try:
        return osascript(
            'tell application "System Events" to set p to first process whose unix id is '
            f"{pid}\n"
            'tell application "System Events" to return (name of every window of p as text) '
            '& " / minimized: " & (value of attribute "AXMinimized" of every window of p as text)')
    except (Missing, Unusable, RuntimeError) as error:
        return f"could not be read ({error})"


def click_menu(pid, menu, item, timeout=10):
    """Clicks a menu item the way a person would, through the menu bar. The menu is rebuilt
    after a window changes, so a missing item is waited for; if it never shows, the check fails."""
    end = time.time() + timeout
    while True:
        try:
            events(f'click menu item "{item}" of menu 1 of menu bar item "{menu}" of menu bar 1 '
                   f"of (first process whose unix id is {pid})")
            return
        except Missing as gone:
            check_running()
            if time.time() > end:
                raise Failed(f'FAIL the "{item}" item is not in the {menu} menu: {gone}; '
                             f"{menu} menu now holds: {menu_names(pid, menu)}; "
                             f"windows: {window_names(pid)}")
            time.sleep(0.3)


def focused(pid):
    """The element holding the keyboard: (role, name, value).

    The name is AXTitle, where accesskit puts a node's label. System Events' "description"
    is AXDescription, which falls back to the role's own words ("text field") when unset.
    """
    fields = osascript(FOCUSED % pid).split("\x1f")
    return tuple(fields) if len(fields) == 3 else ("", "", "")


def wanted(kind, key, command):
    """What the native menu should show for one shortcut: (label suffix, char, modifiers, key code)."""
    if command in WINDOW_KEYS:
        return f" ({SYMBOLS[kind]}{key})", "", "", None
    if len(key) > 1 and key not in NAMED:
        raise RuntimeError(f"menus.rs uses a key this check does not know: {key}; add it to NAMED")
    char, vkey = NAMED.get(key, (key, None))
    return "", char, str(MODIFIERS[kind]), vkey


# Items macOS shows under another name: the ⌘, item is "Global settings…" in the File menu elsewhere,
# and "Settings…" here, as macOS 13 and later call it. Quit is listed in the File menu off macOS;
# here it is the app menu's "Quit linecon0", and that item must show ⌘Q too.
RENAMED = {"Global settings…": "Settings…", "Quit": "Quit linecon0"}


def shows(entry, items):
    """Whether the native menu shows this shortcut, and what it shows instead."""
    label, kind, key, command = entry
    suffix, char, mods, vkey = wanted(kind, key, command)
    item = items.get(label + suffix)
    if item is None and label in RENAMED:
        # macOS renames some standard items itself.
        item = items.get(RENAMED[label] + suffix)
    if item is None:
        near = [name for name in items if name.startswith(label)]
        return False, f"no item named {label + suffix!r}" + (f"; found {near}" if near else "")
    _, got_char, got_mods, got_vkey, _, _ = item
    if command in WINDOW_KEYS:
        ok = got_char == ""
    else:
        key_ok = got_char.lower() == char.lower() or (vkey is not None and got_vkey == str(vkey))
        ok = key_ok and got_mods == mods
    return ok, f"char {got_char!r}, modifiers {got_mods or 'none'}, key code {got_vkey or 'none'}"


def shortcut_text(entry):
    label, kind, key, command = entry
    suffix, char, mods, _ = wanted(kind, key, command)
    if command in WINDOW_KEYS:
        return f"{label + suffix} with no key of its own"
    return f"{label} with {SYMBOLS[kind]}{key} (char {char!r}, modifiers {mods})"


def run_once(binary, steps):
    if sys.platform != "darwin":
        raise Unusable("this check needs macOS")
    home = tempfile.mkdtemp(prefix="linecon-menus-")
    exe = os.path.join(home, "linecon")
    shutil.copy(binary, exe)
    open(os.path.join(home, "linecon.portable"), "w").close()
    run.update(home=home, settings_before=os.path.exists(USER_SETTINGS),
               stderr=os.path.join(home, "stderr.txt"),
               error_log=os.path.join(home, "linecon-error.log"))
    expected = read_menus()

    app = start(exe, steps)
    window = Window(app.pid)
    try:
        items = {}
        end = time.time() + 20
        while time.time() < end and not items:
            items = menu_items(app.pid)
            time.sleep(0.5)
        steps.check("the menu bar is there", bool(items), "menu items to read", "none")
        for entry in expected:
            ok, seen = shows(entry, items)
            steps.check(f"the menu shows {entry[0]}'s shortcut", ok, shortcut_text(entry), seen)
        greying(app.pid, items, steps)
        stock_items(items, steps)
        sidebar_marks(app.pid, steps)

        # New Tab opens the picker. Pressed once it is open; a second run would close it again.
        before = window.count("New tab")
        chord("t", "command down")
        time.sleep(1.5)
        after = window.count("New tab")
        steps.check("Command+T opens the new tab picker once", after == before + 1,
                    f"{before + 1} elements showing 'New tab'", f"{after}")
        code(ESCAPE)
        time.sleep(1)

        # Find or Connect puts the keyboard in its field. A second run would close it.
        chord("k", "command down")
        time.sleep(1.5)
        role, name, _ = focused(app.pid)
        steps.check("Command+K opens the finder once, with the keyboard in it", role == "AXTextField",
                    "a text field with the keyboard", f"{role or 'nothing'} {name!r}")

        set_clipboard("menu-paste")
        chord("v", "command down")
        # The paste lands after the app's next frame, which on a slow runner can be later than
        # a fixed sleep. Wait for the text; the comparison stays exact, and a paste that never
        # happens still reads empty and fails.
        end = time.time() + 10
        value = focused(app.pid)[2]
        while value != "menu-paste" and time.time() < end:
            time.sleep(0.5)
            value = focused(app.pid)[2]
        steps.check("Command+V pastes into the field", value == "menu-paste", "'menu-paste'", repr(value))
        set_clipboard("something else")
        chord("a", "command down")
        chord("c", "command down")
        time.sleep(1)
        steps.check("Command+C copies from the field", get_clipboard() == "menu-paste",
                    "'menu-paste' on the clipboard", repr(get_clipboard()))
        code(ESCAPE)
        time.sleep(1)

        # Session Settings opens the settings once. With no session they are the global ones,
        # in a sheet with one "Close settings" button; a second press would close it again.
        before = window.count("Close settings")
        chord("i", "command down")
        time.sleep(1.5)
        after = window.count("Close settings")
        steps.check("Command+I opens Session Settings once", before == 0 and after == 1,
                    "one 'Close settings' button", f"{before} before, {after} after")
        code(ESCAPE)
        time.sleep(1)

        # The Session Manager opens as a window of its own, in front, with the keyboard in its
        # search. The search is only there to find if that window has an accessibility tree
        # of its own (the eframe patch in vendor/eframe).
        chord("o", "command down")
        end = time.time() + 10
        title = osascript(FOCUSED_WINDOW % app.pid)
        while title != "linecon0 sessions" and time.time() < end:
            time.sleep(0.5)
            title = osascript(FOCUSED_WINDOW % app.pid)
        steps.check("Command+O opens the Session Manager in front", title == "linecon0 sessions",
                    "the window 'linecon0 sessions' in front", repr(title))
        end = time.time() + 10
        role, name, _ = focused(app.pid)
        while (role, name) != ("AXTextField", "Search sessions") and time.time() < end:
            time.sleep(0.5)
            role, name, _ = focused(app.pid)
        steps.check("the Session Manager's search has the keyboard", (role, name) == ("AXTextField", "Search sessions"),
                    "the text field 'Search sessions'", f"{role or 'nothing'} {name!r}")
        window_menu(app.pid, steps)
    except Exception:
        diagnose(app, steps)
        raise
    finally:
        app.kill()
        app.wait(10)

    if os.environ.get("LINECON_DESKTOP_ONLY_ROUNDS"):
        try:
            run["lldb"].wait(60)
        except subprocess.TimeoutExpired:
            print("lldb is still running", flush=True)
        shutil.rmtree(home, ignore_errors=True)
        return

    # A second start, with sessions open, for what needs them.
    devices = [FakeDevice(), FakeDevice()]
    app = start(exe, steps)
    try:
        with_sessions(app.pid, devices, steps)
        confirmations(app, devices, steps)
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
    except Exception:
        diagnose(app, steps)
        raise
    finally:
        app.kill()
        app.wait(10)
        if "lldb" in run:
            try:
                run["lldb"].wait(60)
            except subprocess.TimeoutExpired:
                print("lldb is still running", flush=True)
        shutil.rmtree(home, ignore_errors=True)


def trace(pid):
    """Temporary (#699): a debugger logs every change to a view's subviews."""
    commands = []
    # What AppKit works the collection behaviour out from, once, before anything runs.
    commands.append("image lookup -rn 'ollectionBehavior' AppKit")
    for name in ("-[NSWindow _effectiveCollectionBehavior]",
                 "-[NSWindow _cacheAndSetPropertiesForCollectionBehavior:]",
                 "-[NSWindow(NSFullScreen) canEnterFullScreenMode]",
                 "-[NSWindow showsFullScreenButton]",
                 "-[NSWindow _currentlyAllowsFullScreenMode]",
                 "-[NSWindow(NSFullScreen) _implicitlyAllowsFullScreenPrimary]",
                 "-[NSWindow _implicitlyTileable]",
                 "-[NSWindow _implicitlyDisallowTiling]",
                 "-[NSWindow _defaultCollectionBehavior]",
                 "-[NSThemeFrame _updateButtons]"):
        commands.append(f'disassemble -n "{name}"')
    # Only where the value differs from the last one: 53 bytes in, past the "same as before" return.
    # rbx is the window, rax the old value, r14 the new one.
    commands.append('breakpoint set -n "-[NSWindow _cacheAndSetPropertiesForCollectionBehavior:]" -K false -R 53 '
                    '-G true -C "register read rbx rax r14" -C "bt 45" '
                    # One value each: lldb can't call a method that takes a list of values.
                    + " ".join(f'-C "expr -t 5000000 -l objc -- {ask}"' for ask in (
                        "(unsigned long)[(id)$rbx styleMask]", "(unsigned long)[(id)$rbx collectionBehavior]",
                        "(unsigned long)[[(id)$rbx sheets] count]", "(int)(char)[(id)$rbx isMiniaturized]",
                        "(int)(char)[(id)$rbx isVisible]", "(long)[(id)$rbx level]",
                        "(int)(char)[(id)$rbx _implicitlyAllowsFullScreenPrimary]")))
    tree = 'expr -l objc -O -- [[NSApp windows] valueForKeyPath:@"contentView.superview._subtreeDescription"]'
    commands.append('breakpoint set -n objc_exception_throw -G true -C "po (id)$rdi" -C "bt 60" '
                    f"-C '{tree}'")
    commands += ["breakpoint list -b", "continue"]
    path = os.path.join(os.environ["RUNNER_TEMP"], "lldb.cmds")
    with open(path, "w", encoding="utf-8") as out:
        out.write("\n".join(commands) + "\n")
    with open(os.path.join(os.environ["RUNNER_TEMP"], "lldb.log"), "a", encoding="utf-8") as log:
        run["lldb"] = subprocess.Popen(["sudo", "lldb", "--batch", "-p", str(pid), "-s", path,
                                        "-k", "thread backtrace all", "-k", "quit"],
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    time.sleep(60)


def alive(pid):
    """The debugger is the program's parent once attached, so Popen.poll() sees no child
    and reports exit 0. Ask for the process instead; lldb.log has how it ended."""
    state = subprocess.run(["ps", "-o", "state=", "-p", str(pid)], capture_output=True,
                           text=True).stdout.strip()
    return bool(state) and not state.startswith("Z")


def start(exe, steps):
    """Starts the copy and brings it to the front."""
    run["started"] = time.time()
    with open(run["stderr"], "w", encoding="utf-8") as errors:
        app = subprocess.Popen([exe], stderr=errors)
    run["app"] = app
    time.sleep(8)
    if app.poll() is not None:
        diagnose(app, steps)
    steps.check("the window opens", app.poll() is None, "the program running", f"it exited with {app.returncode}")
    events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
    time.sleep(1)
    front = osascript(FRONT)
    if front != "linecon":
        app.kill()
        raise Unusable(f"{front!r} stays in front of the app, so keys would go to it")
    # Attached just before the minimize loop: attached earlier, the checks before it failed.
    global attach_trace
    if os.environ.get("LINECON_DESKTOP_LLDB"):
        def attach_trace():
            trace(app.pid)

            def poll():
                if not alive(app.pid):
                    app.returncode = -signal.SIGKILL  # not known here; see lldb.log
                return app.returncode

            app.poll = poll
            steps.check("the app is running under the debugger", app.poll() is None,
                        "the program running", f"it exited with {app.returncode}")
    return app


attach_trace = None


def state(pid, label):
    """(enabled, marked) for one menu item, or None when the menus have no such item."""
    name = native(label)
    if name not in MENU_OF:
        item = menu_items(pid).get(name)
        return None if item is None else (item[4], item[5] == MARK)
    try:
        enabled, mark = osascript(ONE_ITEM % (pid, name, MENU_OF[name])).split("\x1f", 1)
    except RuntimeError:
        # The item has gone from where it was; the full read says whether it is anywhere.
        item = menu_items(pid).get(name)
        return None if item is None else (item[4], item[5] == MARK)
    return enabled == "true", mark == MARK


def greying(pid, items, steps):
    """Scenario 1.1: with no session, what needs one is greyed out and the rest is not."""
    for menu, label in NEEDS_SESSION:
        item = items.get(native(label))
        seen = "no such item" if item is None else f"enabled in {item[0]}"
        steps.check(f"with no session, {menu} > {label} is greyed out",
                    item is not None and item[0] == menu and not item[4], "greyed out", seen)
    for menu, label in ALWAYS:
        item = items.get(native(label))
        seen = "no such item" if item is None else f"greyed out in {item[0]}"
        steps.check(f"with no session, {menu} > {label} still works",
                    item is not None and item[0] == menu and item[4], "enabled", seen)


def stock_items(items, steps):
    """The items every Mac program has, each in its menu with its key."""
    for menu, label, char, mods in STOCK:
        item = items.get(label)
        if item is None:
            ok, seen = False, "no such item"
        else:
            got_menu, got_char, got_mods = item[0], item[1], item[2]
            in_menu = got_menu == menu if menu else got_menu not in ("File", "Edit", "View", "Window")
            ok = in_menu and (char is None or (got_char.lower() == char.lower()
                                                         and got_mods in mods))
            seen = f"in {got_menu}, char {got_char!r}, modifiers {got_mods or 'none'}"
        want = f"in {menu or 'the app menu'}" + (f", char {char!r}, modifiers {' or '.join(sorted(mods))}" if char else "")
        steps.check(f"{menu or 'the app menu'} > {label} is there", ok, want, seen)
    steps.check("no item is still called Global settings…", "Global settings…" not in items,
                "Settings… only", "a Global settings… item")


def on_screen(pid):
    """Temporary (#699): the ordinary windows on screen, asked of the window server, so
    nothing is read from linecon through Accessibility."""
    import Quartz
    windows = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly,
                                                Quartz.kCGNullWindowID)
    return sum(1 for w in windows
               if w["kCGWindowOwnerPID"] == pid and w["kCGWindowLayer"] == 0
               and w["kCGWindowBounds"]["Height"] > 100)


def minimized(pid, title):
    if os.environ.get("LINECON_DESKTOP_NO_AX_READ"):
        count = on_screen(pid)
        print(f"on screen: {count}", flush=True)
        return count < 2
    return osascript(f'tell application "System Events" to return value of attribute "AXMinimized" '
                     f'of window "{title}" of (first process whose unix id is {pid})') == "true"


def last_behaviors(lines):
    """Temporary (#699): {window: [title or None, last collection behaviour written down]}."""
    seen, title = {}, None
    for line in lines:
        called = re.search(r'allow_full_screen: called, title "(.*)"$', line)
        if called:
            title = called.group(1)
            continue
        window = re.search(r"window=(0x[0-9a-f]+)", line)
        if not window:
            continue
        entry = seen.setdefault(window.group(1), [None, None])
        for name in ("behavior_after", "after", "behavior"):
            # "after" is the style mask in a setStyleMask line, which has behavior_after too.
            value = re.search(rf"\b{name}=(0x[0-9a-f]+)", line)
            if value:
                entry[1] = int(value.group(1), 16)
                break
        if "allow_full_screen: window=" in line:
            entry[0] = title
    return seen


def main_window_is_set(steps):
    """Temporary (#699): the rounds say nothing unless the main window has the setting."""
    with open(os.environ["LINECON_699_LOG"], encoding="utf-8", errors="replace") as f:
        seen = last_behaviors(f)
    print(f"collection behaviours before the rounds: {seen}", flush=True)
    main = [value for title, value in seen.values() if title and title != "linecon0 sessions"]
    steps.check("the main window reads 0x80 before the rounds", main == [0x80],
                "one main window with 0x80", f"{[hex(v) for v in main] or 'no main window that was set'}")


def window_menu(pid, steps):
    """The Window menu lists the open windows, Command+M minimizes the one in front, and
    choosing it from the list brings it back. Called with the Session Manager in front."""
    title = "linecon0 sessions"
    if os.environ.get("LINECON_DESKTOP_ONLY_ROUNDS"):
        # Reading every menu took over a minute here once, and cost the whole run.
        main_window_is_set(steps)
    else:
        seen = wait_for(lambda: menu_items(pid).get(title, ("",))[0], "Window")
        steps.check("the Window menu lists the Session Manager window", seen == "Window",
                    f"'{title}' in Window", f"in {seen or 'no menu'}")
    if attach_trace:
        attach_trace()
    for turn in range(int(os.environ.get("LINECON_DESKTOP_MINIMIZE") or 1)):
        print(f"minimize {turn + 1}", flush=True)
        check_running()
        chord("m", "command down")
        seen = wait_for(lambda: minimized(pid, title), True)
        steps.check("Command+M minimizes the window in front", seen, "minimized", "still showing")
        click_menu(pid, "Window", title)
        seen = wait_for(lambda: minimized(pid, title), False)
        if seen and "lldb" in run:
            # A stop in the debugger holds the program up for a while.
            seen = wait_for(lambda: minimized(pid, title), False, timeout=90)
        steps.check("choosing it from the Window menu brings it back", not seen, "showing", "minimized")
        time.sleep(1)


def sidebar_marks(pid, steps):
    """Scenarios 1.1 and 1.6: the Sidebar mark follows the sidebar, and the two Sessions in ...
    entries carry one mark between them."""
    steps.check("Sidebar is marked while the sidebar is open", state(pid, "Sidebar") == (True, True),
                "enabled and marked", f"(enabled, marked) {state(pid, 'Sidebar')}")
    chord("b", "command down")
    seen = wait_for(lambda: state(pid, "Sidebar"), (True, False))
    steps.check("Command+B hides the sidebar and clears the Sidebar mark", seen == (True, False),
                "enabled, not marked", f"(enabled, marked) {seen}")
    chord("b", "command down")
    seen = wait_for(lambda: state(pid, "Sidebar"), (True, True))
    steps.check("Command+B shows the sidebar and marks Sidebar again", seen == (True, True),
                "enabled and marked", f"(enabled, marked) {seen}")

    places = ("Sessions in Sidebar", "Sessions in Separate Window")

    def marks():
        return tuple(state(pid, label)[1] for label in places)

    steps.check("the sessions start in the sidebar, marked there only", marks() == (True, False),
                "(Sidebar, Separate Window) marked (True, False)", f"{marks()}")
    click_menu(pid, "View", places[1])
    seen = wait_for(marks, (False, True))
    steps.check("View > Sessions in Separate Window moves the mark to it alone", seen == (False, True),
                "(Sidebar, Separate Window) marked (False, True)", f"{seen}")
    # With the sessions in their own window there is no sidebar to show or focus.
    for label in ("Sidebar", "Focus Sidebar"):
        seen = wait_for(lambda: state(pid, label)[0], False)
        steps.check(f"with the sessions in their own window, {label} is greyed out", seen is False,
                    "greyed out", "enabled")
    events(f"set frontmost of (first process whose unix id is {pid}) to true")
    time.sleep(1)
    click_menu(pid, "View", places[0])
    seen = wait_for(marks, (True, False))
    steps.check("View > Sessions in Sidebar moves the mark back to it alone", seen == (True, False),
                "(Sidebar, Separate Window) marked (True, False)", f"{seen}")
    seen = wait_for(lambda: state(pid, "Focus Sidebar")[0], True)
    steps.check("with the sessions back in the sidebar, Focus Sidebar works again", seen is True,
                "enabled", "greyed out")


def with_sessions(pid, devices, steps):
    """Scenarios 1.5 and 1.7, with two raw sessions open in two tabs."""
    for number, device in enumerate(devices, 1):
        connect(f"raw://127.0.0.1:{device.port}")
        steps.check(f"raw session {number} connects", device.connected.wait(20),
                    "a connection within 20 s", "none")
        time.sleep(1.5)

    seen = state(pid, "Reconnect")
    steps.check("with a session, Session > Reconnect works", seen is not None and seen[0],
                "enabled", f"(enabled, marked) {seen}")

    # Logging is on by default, but the check only needs the mark to follow each change.
    first = state(pid, "Log Session")
    steps.check("Session > Log Session can be used", first is not None and first[0],
                "enabled", f"(enabled, marked) {first}")
    for turn in (not first[1], first[1]):
        click_menu(pid, "Session", "Log Session")
        seen = wait_for(lambda: state(pid, "Log Session"), (True, turn))
        steps.check(f"Session > Log Session turns logging {'on' if turn else 'off'} and the mark follows",
                    seen == (True, turn), f"enabled, {'marked' if turn else 'not marked'}",
                    f"(enabled, marked) {seen}")

    # Two tabs: the active one can go to a window of its own.
    steps.check("one window to start with", window_count(pid) == 1, "1 window", f"{window_count(pid)}")
    enabled, listed = submenu(pid, "Window", "Move Tab to Window")
    steps.check("with one window, Move Tab to Window lists nothing", not enabled and not listed,
                "greyed out, no entries", f"enabled {enabled}, entries {listed}")
    seen = wait_for(lambda: state(pid, "Move Tab to New Window"), (True, False))
    steps.check("with two tabs, Window > Move Tab to New Window works", seen == (True, False),
                "enabled", f"(enabled, marked) {seen}")
    click_menu(pid, "Window", "Move Tab to New Window")
    seen = wait_for(lambda: window_count(pid), 2)
    steps.check("Window > Move Tab to New Window opens a second window", seen == 2, "2 windows", f"{seen}")

    # The new window is in front, so the menu offers the main window by its name.
    time.sleep(1)
    seen = wait_for(lambda: submenu(pid, "Window", "Move Tab to Window"), (True, ["main window"]))
    steps.check("Window > Move Tab to Window lists the main window", seen == (True, ["main window"]),
                "enabled, listing 'main window' only", f"enabled {seen[0]}, entries {seen[1]}")
    click_submenu(pid, "Window", "Move Tab to Window", "main window")
    seen = wait_for(lambda: window_count(pid), 1)
    steps.check("choosing the main window moves the tab back and closes the empty window", seen == 1,
                "1 window", f"{seen}")
    steps.check("the moved session stays connected", not any(d.closed.is_set() for d in devices),
                "both connections open", "one closed")


ASKS = "The session is connected"


def answer(window, steps, what, button):
    """Waits for the close question, then presses one of its buttons."""
    steps.check(f"{what} asks first", bool(window.wait_text(ASKS)), f"{ASKS!r} on screen",
                f"window texts {window.texts()[:40]}")
    missing = window.press(button)
    steps.check(f"the question's {button} button can be pressed", missing is None,
                f"a {button!r} button", f"window texts {missing}")
    steps.check(f"{button} puts the question away", window.wait_gone(ASKS), "the question gone",
                "still on screen")


def confirmations(app, devices, steps):
    """Scenarios 5.1 and 5.2, on the two connected raw sessions with_sessions leaves open."""
    window = Window(app.pid)
    still_open = lambda: [d for d in devices if not d.closed.is_set()]

    chord("w", "command down")
    answer(window, steps, "Command+W on a connected session", "Cancel")
    time.sleep(1)
    steps.check("Cancel keeps the session connected", len(still_open()) == 2,
                "both connections open", f"{len(still_open())} open")
    chord("w", "command down")
    answer(window, steps, "Command+W again", "Close")
    wait_for(lambda: len(still_open()), 1)
    steps.check("Close ends that session's connection, and only that one", len(still_open()) == 1,
                "one connection left open", f"{len(still_open())} open")
    if len(still_open()) != 1:
        return
    live = still_open()[0]

    # A split pane opens a second connection to the same device. Closing it asks the same way.
    chord("d", "command down")
    seen = wait_for(lambda: len(live.others), 1, timeout=20)
    steps.check("Command+D splits the pane and connects it", seen == 1, "a second connection",
                f"{seen}")
    if seen != 1:
        return
    pane = live.others[0]
    time.sleep(1.5)
    chord("w", "command down")
    answer(window, steps, "Command+W on a connected split pane", "Cancel")
    time.sleep(1)
    steps.check("Cancel keeps the split pane connected", not pane.is_set() and not live.closed.is_set(),
                "both panes' connections open", f"pane closed {pane.is_set()}, other closed {live.closed.is_set()}")
    chord("w", "command down")
    answer(window, steps, "Command+W on the split pane again", "Close")
    steps.check("Close ends the split pane's connection", pane.wait(10), "that connection closed",
                "still open")
    time.sleep(1)
    steps.check("the other pane stays connected", not live.closed.is_set(), "its connection open",
                "closed")

    # Quit from the menu, through its shortcut.
    chord("q", "command down")
    hit = window.wait_text("Quit linecon0?")
    steps.check("Command+Q with a connected session asks first", bool(hit), "'Quit linecon0?' on screen",
                f"window texts {window.texts()[:40]}")
    missing = window.press("Cancel")
    steps.check("the quit question's Cancel button can be pressed", missing is None,
                "a 'Cancel' button", f"window texts {missing}")
    time.sleep(2)
    steps.check("Cancel leaves the app running", app.poll() is None, "the program running",
                f"it exited with {app.returncode}")
    steps.check("and the session connected", not live.closed.is_set(), "its connection open", "closed")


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
