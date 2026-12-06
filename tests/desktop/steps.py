"""What every desktop check script shares: named steps, readable failures and exit codes.

A script passes its own run_once(binary, steps) to main(). run_once makes its own portable
copy, calls steps.check() for each step, and tidies up after itself.

    ok  <step>                              each step that passed
    FAIL <step>: <expected> / <seen>        the first step that failed, with a screenshot
                                            taken then, while the app is still on screen

Exit codes: 0 every step passed, 1 a step failed, 2 the machine can't run the check (no
Accessibility access, a system dialog over the app, a missing tool), with one line saying why.

Two settings, both unset in the normal CI run:
    LINECON_DESKTOP_REPEAT=N    run the whole script N times, each on a fresh copy
    LINECON_DESKTOP_BREAK=name  turn the named step's result around, so the script must fail
                                there; this proves the check can fail
Standard library only.
"""
import os
import subprocess
import sys


class Failed(Exception):
    """A step did not do what it should."""


class Unusable(Exception):
    """The machine can't run this check. Not a linecon failure."""


class Steps:
    def __init__(self, shot=None):
        self.broken = os.environ.get("LINECON_DESKTOP_BREAK", "")
        self.seen = set()
        self.shot = shot

    def check(self, name, ok, expected, seen):
        """Prints the step's result. A failure stops the run."""
        self.seen.add(name)
        if name == self.broken:
            ok = not ok
            expected = f"(broken on purpose) {expected}"
        if ok:
            print(f"ok  {name}", flush=True)
            return
        # Take the screenshot now: by the time the failure reaches main() the app is closed.
        screenshot(self.shot)
        self.shot = None
        raise Failed(f"FAIL {name}: {expected} / {seen}")


def screenshot(path):
    """Saves the whole screen. Evidence only: no check reads it."""
    if not path:
        return
    if sys.platform == "win32":
        command = [
            "powershell", "-NoProfile", "-Command",
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; "
            "$b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; "
            "$i=New-Object System.Drawing.Bitmap $b.Width,$b.Height; "
            "[System.Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); "
            f"$i.Save('{path}')",
        ]
    elif sys.platform == "darwin":
        command = ["screencapture", "-x", path]
    else:
        return
    subprocess.run(command, check=False)


def main(run_once, leftovers=None):
    """Runs the script and returns its exit code.

    leftovers(), when given, returns a list of what a run left behind (files, accounts,
    known-hosts entries, helper processes). It must be empty after every run.
    """
    if len(sys.argv) < 2:
        print(f"usage: {os.path.basename(sys.argv[0])} <linecon binary> [screenshot path]")
        return 2
    binary = os.path.abspath(sys.argv[1])
    shot = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
    repeat = int(os.environ.get("LINECON_DESKTOP_REPEAT") or 1)
    for index in range(1, repeat + 1):
        if repeat > 1:
            print(f"run {index} of {repeat}", flush=True)
        steps = Steps(shot)
        try:
            run_once(binary, steps)
            if leftovers:
                left = leftovers()
                steps.check("the run leaves nothing behind", not left, "nothing", ", ".join(left))
        except Unusable as reason:
            print(f"cannot run here: {reason}", flush=True)
            return 2
        except Failed as failure:
            print(failure, flush=True)
            # A failure raised without check() has no screenshot yet.
            screenshot(steps.shot)
            return 1
        if steps.broken and steps.broken not in steps.seen:
            print(f"cannot run here: no step is named {steps.broken!r}", flush=True)
            return 2
    return 0
