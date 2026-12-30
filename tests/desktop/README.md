# Desktop key checks

CI presses real keys in the real window on Windows and macOS, and checks the exact bytes a
device receives. The device is `fake_device.py`, a TCP server reached as a raw session.

    python tests/desktop/windows_keys.py target/release/linecon.exe keys-screen.png   # pip install pywinauto
    python3 tests/desktop/mac_keys.py target/release/linecon keys-screen.png          # needs Accessibility access

Each script runs a portable copy of the binary, so it starts with no settings and leaves none
behind. On Windows the quick connect box is found by its screen reader name.

On Windows, egui-winit turns Ctrl+V into a paste and drops the key when there is no text to
paste, so with an empty clipboard the app takes the release of V as the press. The script
checks that the device still gets Ctrl+V with the clipboard cleared. Ctrl+V let go after Ctrl
is not caught.

## Starting and connecting (macOS)

`mac_keys.py`, `mac_dialogs.py` and `mac_menus.py` start linecon and open sessions through
`mac_app.py`. It waits up to 20 s for the first window and prints how long that took, on a pass
too. Then it brings the window to the front once and waits up to 10 s for it to be there with
the keyboard. To connect, it presses Command+K once, waits for a text field to have the
keyboard, types the address, and presses Return once the field holds all of it. No key is
pressed a second time.

When a step fails, the log says whether linecon is still running (or its exit code or signal),
which program is in front, linecon's windows, and which element has the keyboard with how many
characters are in it. It also has what linecon wrote to stderr and `linecon-error.log` and any
crash report. The screenshot is taken before linecon is closed.

A late window, a window that won't come to the front, a finder that doesn't open, an address
cut short and a program that has exited are failed steps (exit code 1). No Accessibility
access, a System Events that doesn't answer, and a prompt from macOS itself in front mean the
machine can't run the check (exit code 2).

`python3 -m unittest test_mac_app test_mac_menus_wait` in this folder plays each of these
through with a stand-in for the Mac, on any system. CI doesn't run them.

## Launch check (Windows)

`windows_launch.py` starts a portable copy through the shell's open action from `pythonw`,
which has no console, the same call Explorer makes on a double-click. It watches every
top-level window shown during startup (a window event hook plus a list of windows every
10 ms) until the main window has been up for a second, and fails, naming the window's class,
title and process, if any other window shows. Then it runs `--help` from bash and checks the
text appears there and bash gets exit code 0. It needs build 26100 or later (windows-2025 in
CI); older Windows ignores the manifest setting it checks (#462).

    python tests/desktop/windows_launch.py target/release/linecon.exe launch-screen.png

`steps.py` is shared by the scripts that use it: `LINECON_DESKTOP_REPEAT=N` runs the script N
times, and `LINECON_DESKTOP_BREAK=<step name>` turns one step's result around to prove the
script can fail there. The normal CI run sets neither.

## Dialog and mouse checks (Windows)

`windows_dialogs.py` runs after the key checks. It starts an unprivileged OpenSSH server on a
free loopback port with a throwaway host key and a throwaway local account made for the run
(both removed on exit), and drives the real window with real input.

    python tests/desktop/windows_dialogs.py target/release/linecon.exe dialogs-screen.png   # pip install pywinauto pillow
    python3 tests/desktop/mac_dialogs.py target/release/linecon dialogs-screen.png          # pip install pillow pyobjc-framework-Quartz; needs sudo and Accessibility

`LINECON_DIALOGS_ROUNDS=N` makes the Windows script answer the host key card with Connect once
N times in a row, to catch a miss that happens once in many runs. When Connect once reaches no
password prompt, the script says whether the card was still up, the session had ended, or
neither, and prints where it clicked and the tail of the sshd log.

| Check | Windows | macOS |
|---|---|---|
| Refused connection shows its reason | automated | automated |
| Host-key card: Cancel, Connect once, Trust and remember | automated | automated |
| Password prompt: cancel logs nothing in, typed password logs in | automated | automated |
| Drag select, double-click a word, click elsewhere clears | automated | automated |
| Paste, multi-line paste warning | yes (Shift+Insert, card answered) | yes (Cmd+V, card answered) |
| Update offer, Update, Restart now, Skip, Later | automated (`tests/update/self_update.py`, window cases) | automated (plain binary; the `.app` swap is by hand) |

Results are judged by exact clipboard contents, screen reader names and the server's own log of
logins. Screenshots are evidence only. Drag anchors about 6 px late (linecon #92), so the drag
starts a little left of the word.

## Menu checks (macOS)

`mac_menus.py` reads every item of the native menu bar through System Events and checks that
each shortcut in `crates/linecon/src/app/menus.rs` shows on its item. A mismatch names what
`menus.rs` says and what the menu shows. Then it presses the main shortcuts once each:
Command+T opens the new tab picker, Command+K opens the finder with the keyboard in it,
Command+V and Command+C paste into and copy from that field, Command+I opens Session Settings,
and Command+O brings the Session Manager window to the front with the keyboard in its search.
That last check reads the Session Manager's own accessibility tree, which eframe only builds for
the main window without the patch in `vendor/eframe`. The items every Mac program has are
checked too: Settings… (Command+,) in the app menu, Minimize (Command+M), Zoom and Bring All to
Front in Window, and Enter Full Screen (Control+Command+F, or Fn+F where macOS uses the Globe key) in View. With the Session Manager in
front, Window lists it, Command+M minimizes it, and choosing it from Window brings it back.

A second start opens two raw sessions against `fake_device.py`. Session > Reconnect is enabled
and Log Session's check mark follows each click. Window > Move Tab to New Window opens a second
window, and Move Tab to Window then lists the main window and moves the tab back. The close
and quit questions come last: Command+W on a connected session asks, Cancel keeps it connected
and Close ends it. A split pane (Command+D) asks the same way, and Command+Q asks before quitting,
with Cancel leaving the app running.

    python3 tests/desktop/mac_menus.py target/release/linecon menus-screen.png   # uses mac_dialogs.py's helpers; needs Accessibility

## Menu checks (Windows)

`windows_menus.py` opens each title of the menu row the app draws, reads every item through UI
Automation, and checks that each shortcut in `menus.rs` shows on its item as Windows spells it
(Ctrl+Shift+T, Ctrl+Tab, Alt+Right). Each item's screen reader name is its label followed by
its shortcut. Then it presses Ctrl+Shift+T, Ctrl+Shift+K, Ctrl+Shift+I and Ctrl+Shift+O once each, judged as
on macOS. A window from another program in front of the app exits 2.

With no session, the items that need one are disabled and the rest are enabled. A second start
draws on the GPU path. Each item's check mark is read from its UI Automation toggle state:
Ctrl+Shift+B clears and sets the Sidebar mark, and View > Sessions in Separate Window and back
moves the one mark between the two Sessions in ... items. Then it opens two raw sessions, checks
that Log Session's mark follows each click, moves one tab to a window of its own, and moves
the other after it from Window > Move Tab to Window. A third start checks the close and quit
questions: Cancel on Ctrl+Shift+W keeps the session, a split pane (Ctrl+Shift+D) asks and
Close ends only its connection, and File > Quit asks, with Cancel leaving the app running.
`windows_keys.py` checks that confirming Ctrl+Shift+W closes the tab.

| Check | Windows | macOS |
|---|---|---|
| Every shortcut shows on its menu item | automated | automated |
| Main shortcuts run once | automated | automated |
| Items that need a session are greyed out without one | automated | automated |
| Sidebar check marks follow the sidebar | automated | automated |
| Log Session check mark follows logging | automated | automated |
| Move Tab to New Window, Move Tab to Window | automated | automated |
| Close a connected tab or pane: asks, Cancel keeps it, Close ends it | automated | automated |
| Quit with a connected session asks, Cancel keeps the app running | automated | automated |

    python tests/desktop/windows_menus.py target/release/linecon.exe menus-screen.png   # pip install pywinauto

## Writing a desktop check

New checks, and the macOS scripts so far, use `steps.py`. A script defines
`run_once(binary, steps)` and, if it can leave anything behind, `leftovers()`, then ends with
`sys.exit(steps.main(run_once, leftovers))`.

- `run_once` makes its own portable copy of the binary, starts it, and calls
  `steps.check(name, ok, expected, seen)` for each step. The first failed step stops the run.
  It tidies up in a `finally` block.
- `leftovers()` returns a list of what the run left behind: the portable copy, settings in the
  user's folder, known-hosts changes, accounts, helper processes. It must be empty after every
  run, and is checked as the last step.
- Raise `steps.Unusable("why")` when the machine can't run the check: no Accessibility access,
  a missing tool or package, no sudo. That is not a linecon failure.

Each passed step prints `ok  <step>`. The first failed step prints
`FAIL <step>: <expected> / <seen>` and saves a screenshot to the path given as the second
argument, taken as the step fails, while the app is still on screen.

| Exit code | Meaning |
|---|---|
| 0 | every step passed |
| 1 | a step failed |
| 2 | the machine can't run the check, with one line saying why |

Two settings, both unset in CI:

- `LINECON_DESKTOP_REPEAT=N` runs the whole script N times, each on a fresh copy. The second
  run proves the first left nothing behind.
- `LINECON_DESKTOP_BREAK=<step name>` turns that step's result around, so the script must fail
  there with exit 1. This proves the check can fail. A name that matches no step exits 2.
