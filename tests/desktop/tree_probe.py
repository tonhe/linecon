"""Temporary: prints what the accessibility tree shows of the real window, to plan the menu checks.

    python tests/desktop/tree_probe.py <linecon binary>

Opens a portable copy, then prints the tree at each stage: at start, after New Tab, with the
File menu open, with Session Settings open and with the Session Manager open. Removed once
the menu checks are written.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

MAC = sys.platform == "darwin"


def stage(name):
    print(f"\n===== {name} =====", flush=True)


# ---------- macOS ----------

MAC_DUMP = r'''
on run argv
  set thePid to (item 1 of argv) as integer
  set out to ""
  tell application "System Events"
    set p to first process whose unix id is thePid
    repeat with w in (windows of p)
      set out to out & "WINDOW " & (name of w) & linefeed
      repeat with e in (entire contents of w)
        set line_ to ""
        try
          set line_ to line_ & (role of e)
        end try
        try
          set line_ to line_ & " name=" & (name of e)
        end try
        try
          set line_ to line_ & " desc=" & (description of e)
        end try
        try
          set line_ to line_ & " value=" & (value of e)
        end try
        try
          set line_ to line_ & " enabled=" & (enabled of e)
        end try
        try
          set line_ to line_ & " focused=" & (focused of e)
        end try
        set out to out & "  " & line_ & linefeed
      end repeat
    end repeat
    repeat with m in (menu bar items of menu bar 1 of p)
      set out to out & "MENU " & (name of m) & linefeed
      try
        repeat with i in (menu items of menu 1 of m)
          set line_ to "  " & (name of i) & " enabled=" & (enabled of i)
          try
            set line_ to line_ & " cmd=" & (value of attribute "AXMenuItemCmdChar" of i)
          end try
          try
            set line_ to line_ & " mods=" & (value of attribute "AXMenuItemCmdModifiers" of i)
          end try
          try
            set line_ to line_ & " mark=" & (value of attribute "AXMenuItemMarkChar" of i)
          end try
          set out to out & line_ & linefeed
        end repeat
      end try
    end repeat
  end tell
  return out
end run
'''


def mac_events(script):
    subprocess.run(["osascript", "-e", f'tell application "System Events" to {script}'], check=False)


def mac_dump(pid):
    run = subprocess.run(["osascript", "-e", MAC_DUMP, str(pid)], capture_output=True, text=True)
    print(run.stdout or run.stderr, flush=True)


def mac(exe):
    app = subprocess.Popen([exe])
    try:
        time.sleep(8)
        mac_events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
        time.sleep(1)
        stage("start")
        mac_dump(app.pid)
        mac_events('keystroke "t" using command down')
        time.sleep(1.5)
        stage("after Cmd+T")
        mac_dump(app.pid)
        mac_events('keystroke "i" using command down')
        time.sleep(1.5)
        stage("after Cmd+I")
        mac_dump(app.pid)
        mac_events("key code 53")
        time.sleep(1)
        mac_events('keystroke "o" using command down')
        time.sleep(1.5)
        stage("after Cmd+O")
        mac_dump(app.pid)
    finally:
        app.kill()


# ---------- Windows ----------

def win_dump(element, depth=0):
    info = element.element_info
    try:
        focused = info.has_keyboard_focus
    except Exception:
        focused = "?"
    try:
        toggle = element.get_toggle_state()
    except Exception:
        toggle = "-"
    print(
        f"{'  ' * depth}{info.control_type} name={info.name!r} enabled={info.enabled} "
        f"focused={focused} toggle={toggle} class={info.class_name!r}",
        flush=True,
    )
    for child in element.children():
        win_dump(child, depth + 1)


def windows(exe):
    from pywinauto import Application, Desktop, keyboard

    app = Application(backend="uia").start(exe, timeout=30, wait_for_idle=False)
    try:
        window = app.window(title="linecon0")
        window.wait("visible ready", timeout=60)
        window.set_focus()
        time.sleep(2)
        stage("start")
        win_dump(window.wrapper_object())
        keyboard.send_keys("^+t")
        time.sleep(1.5)
        stage("after Ctrl+Shift+T")
        win_dump(window.wrapper_object())
        try:
            window.child_window(title="File", found_index=0).click_input()
            time.sleep(1)
            stage("with File open (window)")
            win_dump(window.wrapper_object())
            stage("with File open (other top-level windows of the process)")
            for top in Desktop(backend="uia").windows(process=app.process):
                win_dump(top)
            keyboard.send_keys("{ESC}")
            time.sleep(0.5)
        except Exception as error:
            print(f"could not open File: {error}", flush=True)
        keyboard.send_keys("^+i")
        time.sleep(1.5)
        stage("after Ctrl+Shift+I")
        win_dump(window.wrapper_object())
        keyboard.send_keys("{ESC}")
        time.sleep(0.5)
        keyboard.send_keys("^+o")
        time.sleep(1.5)
        stage("after Ctrl+Shift+O")
        win_dump(window.wrapper_object())
    finally:
        app.kill()


def main():
    home = tempfile.mkdtemp(prefix="linecon-probe-")
    exe = os.path.join(home, os.path.basename(sys.argv[1]))
    shutil.copy(sys.argv[1], exe)
    open(os.path.join(home, "linecon.portable"), "w").close()
    try:
        mac(exe) if MAC else windows(exe)
    finally:
        time.sleep(1)
        shutil.rmtree(home, ignore_errors=True)


if __name__ == "__main__":
    main()
