"""Checks the native menu bar on macOS in the real window: every shortcut it shows, and that the
main shortcuts run once.

The shortcuts come from crates/linecon/src/app/menus.rs, the one list the app itself reads, so a
menu that drifts from it fails here with both texts. Menus are read and driven through System
Events, so the shell running this needs Accessibility access, which GitHub's macOS runners grant.
Steps, exit codes and settings are in steps.py.

Usage: python3 mac_menus.py path/to/linecon [screenshot.png]
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

import steps as steps_module
from mac_dialogs import USER_SETTINGS, Window, chord, code, events, get_clipboard, set_clipboard
from steps import Unusable

ESCAPE = 53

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
MODIFIERS = {"Command": 0, "Ctrl": 4 | 8, "Alt": 2 | 8, "AltShift": 1 | 2 | 8, "CommandAlt": 2,
             "CommandShift": 1}

# The commands whose keys the window keeps (window_handles_keys in menus.rs): their menu items
# name the shortcut in the label and claim no key.
HANDLED = re.compile(r"fn window_handles_keys\(.*?matches!\(command,([^)]*)\)", re.S)

SYMBOLS = {"Command": "⌘", "Ctrl": "⌃", "Alt": "⌥", "AltShift": "⌥⇧", "CommandAlt": "⌘⌥",
           "CommandShift": "⌘⇧"}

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
    done = subprocess.run(["osascript", "-e", source], capture_output=True, text=True)
    if done.returncode != 0:
        if "assistive" in done.stderr or "-1719" in done.stderr or "-25211" in done.stderr:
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
    return found


WINDOW_KEYS = set()


def menu_items(pid):
    """Every native menu item: {label: (menu, char, modifiers, key code, enabled, mark)}."""
    items = {}
    for record in osascript(MENU_ITEMS % pid).split("\x1e"):
        fields = record.split("\x1f")
        if len(fields) == 7:
            menu, name, char, mods, vkey, enabled, mark = fields
            items.setdefault(name, (menu, char, mods, vkey, enabled == "true", mark))
    return items


def click_menu(pid, menu, item):
    """Clicks a menu item the way a person would, through the menu bar."""
    events(f'click menu item "{item}" of menu 1 of menu bar item "{menu}" of menu bar 1 '
           f"of (first process whose unix id is {pid})")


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


# Items macOS shows under its own name: since macOS 13 the app menu's ⌘, item reads
# "Settings…" whatever the app calls it.
RENAMED = {"Preferences…": "Settings…"}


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
    run.update(home=home, settings_before=os.path.exists(USER_SETTINGS))
    expected = read_menus()

    app = subprocess.Popen([exe])
    window = Window(app.pid)
    try:
        time.sleep(8)
        steps.check("the window opens", app.poll() is None, "the program running", f"it exited with {app.returncode}")
        events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
        time.sleep(1)
        front = osascript(FRONT)
        if front != "linecon":
            raise Unusable(f"{front!r} stays in front of the app, so keys would go to it")

        items = {}
        end = time.time() + 20
        while time.time() < end and not items:
            items = menu_items(app.pid)
            time.sleep(0.5)
        steps.check("the menu bar is there", bool(items), "menu items to read", "none")
        for entry in expected:
            ok, seen = shows(entry, items)
            steps.check(f"the menu shows {entry[0]}'s shortcut", ok, shortcut_text(entry), seen)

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
        time.sleep(1)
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
        if len(sys.argv) > 2:
            steps_module.screenshot(os.path.abspath(sys.argv[2]))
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
