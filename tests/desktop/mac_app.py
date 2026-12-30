"""Starting linecon and opening a session on macOS, shared by mac_keys.py, mac_dialogs.py and
mac_menus.py, with what a failure needs to explain itself in the log.

Each wait here reads the thing it waits for and has a limit. A key is pressed once: a wait only
reads, so a press that got lost shows up as a failure. Two kinds of failure are kept apart:

- linecon did not do its part (no window in time, not in front, no finder, text missing, gone):
  a failed step, exit code 1.
- the machine did not do its part (no Accessibility access, System Events silent, a prompt from
  macOS in front): exit code 2.
"""
import glob
import os
import signal
import subprocess
import time

from steps import Failed, Unusable, screenshot

RETURN = 36

# Where a copy that is not portable would keep its settings. A run must not create it.
USER_SETTINGS = os.path.expanduser("~/Library/Application Support/linecon")

# Seconds to wait for System Events' answer to one script, for linecon's first window, for that
# window to come to the front, and for the finder to open and to hold what was typed.
ANSWER_LIMIT, WINDOW_LIMIT, FRONT_LIMIT, FINDER_LIMIT = 120, 20, 10, 10
# The same for one answer when a failure is being explained.
EXPLAIN_LIMIT = 15

# Programs macOS itself puts in front to ask or show something. linecon can't take the keyboard
# from them, so these are the machine's fault. Anything else in front is a failed step.
SYSTEM_PROMPTS = {"UserNotificationCenter", "SecurityAgent", "CoreServicesUIAgent", "Setup Assistant",
                  "loginwindow", "ScreenSaverEngine", "universalAccessAuthWarn"}

FRONT = """
tell application "System Events"
  set p to first process whose frontmost is true
  return (name of p) & (ASCII character 31) & (unix id of p)
end tell
"""

HAS_KEYBOARD = """
tell application "System Events"
  try
    set w to value of attribute "AXFocusedWindow" of (first process whose unix id is %d)
    if w is not missing value then return "yes"
  end try
  return "no"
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

# What the run in progress uses: home, app, started, stderr, error_log and each script's own.
run = {}


class Missing(RuntimeError):
    """System Events could not find the element a script named (error -1719). Access is
    fine, or it would have said so: the menu item or window is not there (yet)."""


def ask(source, limit):
    """Runs one script, once. Silence is linecon's fault only if System Events still answers
    a question that has nothing to do with linecon."""
    try:
        return subprocess.run(["osascript", "-e", source], capture_output=True, text=True, timeout=limit)
    except subprocess.TimeoutExpired:
        pass
    try:
        other = subprocess.run(["osascript", "-e", FRONT], capture_output=True, text=True, timeout=EXPLAIN_LIMIT)
        answers = other.returncode == 0
    except subprocess.TimeoutExpired:
        answers = False
    if answers:
        raise Failed(f"FAIL linecon did not answer System Events within {limit} s")
    raise Unusable(f"System Events did not answer within {limit} s")


def no_access(done):
    return "assistive" in done.stderr or "-25211" in done.stderr


def osascript(source, limit=ANSWER_LIMIT):
    done = ask(source, limit)
    if done.returncode != 0:
        if no_access(done):
            raise Unusable("this shell has no Accessibility access, so it cannot read the window")
        # -1719: no such menu or window. -1728: "Can't get" it by name, which is also what
        # System Events says while a window is mid-minimize. Both mean "not there (yet)".
        if "-1719" in done.stderr or "-1728" in done.stderr:
            raise Missing(done.stderr.strip()[:300])
        raise RuntimeError(f"System Events refused a script: {done.stderr.strip()[:300]}")
    return done.stdout.rstrip("\n")


def events(script):
    """Has System Events do one thing, such as press a key. Never sent twice."""
    done = ask(f'tell application "System Events" to {script}', ANSWER_LIMIT)
    if done.returncode != 0:
        if no_access(done):
            raise Unusable("this shell has no Accessibility access, so it cannot press keys")
        if "-1719" in done.stderr:
            raise Missing(done.stderr.strip()[:300])
        raise RuntimeError(f"System Events refused {script!r}: {done.stderr.strip()}")


def typed(text):
    events(f'keystroke "{text}"')


def code(number, using=None):
    events(f"key code {number}" + (f" using {using}" if using else ""))


def chord(letter, using):
    events(f'keystroke "{letter}" using {using}')


def window_count(pid):
    return int(osascript(f'tell application "System Events" to return count of windows of '
                         f'(first process whose unix id is {pid})') or 0)


def focused(pid, limit=ANSWER_LIMIT):
    """The element holding the keyboard: (role, name, value).

    The name is AXTitle, where accesskit puts a node's label. System Events' "description"
    is AXDescription, which falls back to the role's own words ("text field") when unset.
    """
    fields = osascript(FOCUSED % pid, limit).split("\x1f")
    return tuple(fields) if len(fields) == 3 else ("", "", "")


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


def window_names(pid, limit=ANSWER_LIMIT):
    """The windows System Events sees, with whether each is minimized. Never raises."""
    try:
        return osascript(
            'tell application "System Events" to set p to first process whose unix id is '
            f"{pid}\n"
            'tell application "System Events" to return (name of every window of p as text) '
            '& " / minimized: " & (value of attribute "AXMinimized" of every window of p as text)', limit)
    except (Missing, Failed, Unusable, RuntimeError) as error:
        return f"could not be read ({error})"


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


def front(limit=ANSWER_LIMIT):
    """The program in front: (name, pid)."""
    try:
        name, _, pid = osascript(FRONT, limit).partition("\x1f")
    except Missing:
        return "nothing", 0
    return name, int(pid or 0)


def focus_text(element):
    """Where the keyboard is, for the log. Only the length of what the element holds is told:
    it may be a password prompt."""
    role, name, value = element
    return f"role {role!r}, name {name!r}, {len(value)} characters in it" if role else "nothing"


def diagnose(app, steps):
    """What a failed step says about the program, printed while it is still as the step
    left it: whether it runs, what is in front, its windows, where the keyboard is, what it
    wrote, any crash report, and the screen."""
    code = app.poll()
    print(f"linecon (pid {app.pid}) " + ("is still running" if code is None
                                         else f"exited: {how_it_ended(code)}"), flush=True)
    screenshot(steps.shot)
    steps.shot = None
    for name, read in (("in front", lambda: "%s (pid %d)" % front(EXPLAIN_LIMIT)),
                       ("windows", lambda: window_names(app.pid, EXPLAIN_LIMIT)),
                       ("keyboard focus", lambda: focus_text(focused(app.pid, EXPLAIN_LIMIT)))):
        try:
            seen = read()
        except Exception as error:  # Explaining a failure must not replace it.
            seen = f"could not be read ({error})"
        print(f"--- {name}: {seen}", flush=True)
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


def until(read, good, limit):
    """Reads until good(reading) or the time is up. Returns (whether it was good, the last
    reading, seconds taken). Fails at once when linecon has exited."""
    began = time.monotonic()
    while True:
        check_running()
        try:
            seen = read()
        except Missing:
            seen = None
        took = time.monotonic() - began
        if seen is not None and good(seen):
            return True, seen, took
        if took > limit:
            return False, seen, took
        time.sleep(0.3)


def check_no_prompt():
    """Stops the run as unusable when macOS has a prompt of its own in front."""
    name, _ = front()
    if name in SYSTEM_PROMPTS:
        raise Unusable(f"macOS has {name!r} in front, so keys would go to it")


def start(exe, steps):
    """Starts the copy, waits for its window and brings it to the front."""
    home = os.path.dirname(exe)
    run.update(started=time.time(), stderr=os.path.join(home, "stderr.txt"),
               error_log=os.path.join(home, "linecon-error.log"))
    began = time.monotonic()
    with open(run["stderr"], "w", encoding="utf-8") as errors:
        app = subprocess.Popen([exe], stderr=errors)
    run["app"] = app
    try:
        window_opens(app, began, steps)
        comes_to_front(app, steps)
    except BaseException as error:
        if isinstance(error, Exception):
            diagnose(app, steps)
        app.kill()
        app.wait(10)
        raise
    return app


def window_opens(app, began, steps):
    # linecon shows its window once the first frame is drawn, so a window here is one in use.
    count = 0
    while True:
        gone = app.poll() is not None
        if not gone:
            try:
                count = window_count(app.pid)
            except Missing:
                count = 0
        took = time.monotonic() - began
        if gone or count or took > WINDOW_LIMIT:
            break
        time.sleep(0.3)
    if gone:
        seen = f"it exited after {took:.1f} s with {how_it_ended(app.returncode)}"
    elif count:
        seen = f"a window after {took:.1f} s"
        # Printed on a pass too, so a start that gets slower shows up over time.
        print(f"INFO  the window took {took:.1f} s to appear", flush=True)
    else:
        seen = f"no window after {took:.1f} s"
    steps.check("the window opens", not gone and count > 0 and took <= WINDOW_LIMIT,
                f"a window within {WINDOW_LIMIT} s", seen)


def comes_to_front(app, steps):
    events(f"set frontmost of (first process whose unix id is {app.pid}) to true")
    ok, seen, took = until(lambda: (*front(), osascript(HAS_KEYBOARD % app.pid)),
                           lambda now: now[1:] == (app.pid, "yes"), FRONT_LIMIT)
    if not ok:
        check_no_prompt()
    name, pid, keyboard = seen or ("nothing", 0, "no")
    steps.check("the window comes to the front", ok, "linecon in front with the keyboard",
                f"{name!r} (pid {pid}) in front after {took:.1f} s, linecon is pid {app.pid}, "
                f"its window has the keyboard: {keyboard}")


def connect(url, steps):
    """Opens the finder with Command+K, types a URL and presses Return, each once."""
    pid = run["app"].pid
    chord("k", "command down")
    # The session list's own search box is a text field too.
    ok, seen, took = until(lambda: focused(pid),
                           lambda now: now[0] == "AXTextField" and now[1] != "Search sessions", FINDER_LIMIT)
    if not ok:
        check_no_prompt()
    steps.check("the finder opens with the keyboard in it", ok, "a text field with the keyboard after Command+K",
                f"after {took:.1f} s the keyboard is in: {focus_text(seen or ('', '', ''))}")
    typed(url)
    ok, seen, took = until(lambda: focused(pid), lambda now: now[2] == url, FINDER_LIMIT)
    if not ok:
        check_no_prompt()
    steps.check("the finder holds the whole address", ok, f"{url!r}",
                f"{(seen or ('', '', ''))[2]!r} after {took:.1f} s")
    code(RETURN)
