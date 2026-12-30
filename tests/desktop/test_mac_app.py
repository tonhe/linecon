"""Checks of mac_app.py with a stand-in for the Mac, run anywhere: python3 -m unittest test_mac_app
The stand-in answers the scripts mac_app sends to System Events and keeps its own clock, so
each way a start or a connection can go wrong is played through without waiting."""
import contextlib
import io
import os
import signal
import subprocess
import tempfile
import unittest
from unittest import mock

import mac_app
from steps import Failed, Steps, Unusable

URL = "raw://127.0.0.1:4001"
PID = 77
NO_ACCESS = "execution error: osascript is not allowed assistive access. (-1719)"


class Mac:
    """linecon and System Events, as far as mac_app can see them. It is also the Popen result."""

    def __init__(self, **wrong):
        self.window_at = 1.0       # seconds until the window is up, None for never
        self.exits_at = None       # seconds until linecon is gone
        self.exit_code = 3
        self.in_front = "linecon"  # who is in front once linecon has asked to be
        self.keyboard = "yes"
        self.finder = True         # Command+K opens the finder
        self.keeps = len(URL)      # how many typed characters arrive
        self.element = ("AXWindow", "linecon0", "")
        self.access = True
        self.silent = ""           # "linecon": scripts about it hang, "all": every script does
        self.__dict__.update(wrong)
        self.now, self.pid, self.returncode = 0.0, PID, None
        self.asked_front, self.pressed, self.killed = 0, [], False

    def poll(self):
        if self.exits_at is not None and self.now >= self.exits_at:
            self.returncode = self.exit_code
        return self.returncode

    def kill(self):
        self.killed = True

    def wait(self, timeout):
        return self.returncode

    def sleep(self, seconds):
        self.now += seconds

    def run(self, command, timeout=None, **kwargs):
        if command[0] != "osascript":
            return subprocess.CompletedProcess(command, 0, "", "")
        source = command[2]
        about_linecon = str(PID) in source or "key" in source
        if self.silent == "all" or (self.silent == "linecon" and about_linecon):
            self.now += timeout
            raise subprocess.TimeoutExpired(command, timeout)
        if not self.access:
            return subprocess.CompletedProcess(command, 1, "", NO_ACCESS)
        return subprocess.CompletedProcess(command, 0, self.answer(source) + "\n", "")

    def answer(self, source):
        if "count of windows" in source:
            return str(int(self.window_at is not None and self.now >= self.window_at))
        if "set frontmost" in source:
            self.asked_front += 1
            return ""
        if source == mac_app.FRONT:
            return f"{self.in_front}\x1f{PID if self.in_front == 'linecon' else 5}"
        if source == mac_app.HAS_KEYBOARD % PID:
            return self.keyboard
        if source == mac_app.FOCUSED % PID:
            return "\x1f".join(self.element)
        if "AXMinimized" in source:
            return "linecon0 / minimized: false"
        self.pressed.append(source.partition(" to ")[2])
        if 'keystroke "k"' in source:
            if self.finder:
                self.element = ("AXTextField", "", "")
        elif "keystroke" in source:
            self.element = (*self.element[:2], URL[:self.keeps])
        return ""


class MacAppTest(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.TemporaryDirectory()
        self.addCleanup(self.home.cleanup)
        self.addCleanup(mac_app.run.clear)

    def play(self, mac, then_connect=False, broken=""):
        """Starts the stand-in, and connects. Returns (the exception or None, what was printed)."""
        steps = Steps()
        steps.broken = broken
        out = io.StringIO()
        error = None
        with mock.patch("subprocess.run", mac.run), mock.patch("subprocess.Popen", lambda *a, **k: mac), \
                mock.patch("time.sleep", mac.sleep), mock.patch("time.monotonic", lambda: mac.now), \
                mock.patch("time.time", lambda: 4e9 + mac.now), contextlib.redirect_stdout(out):
            try:
                mac_app.start(os.path.join(self.home.name, "linecon"), steps)
                if then_connect:
                    mac_app.connect(URL, steps)
            except Exception as raised:
                error = raised
        return error, out.getvalue()

    def fails(self, mac, *words, kind=Failed, then_connect=False):
        error, out = self.play(mac, then_connect)
        self.assertIs(type(error), kind, error)
        for word in words:
            self.assertIn(word, str(error))
        return out

    def test_a_good_run_presses_each_key_once(self):
        mac = Mac()
        error, out = self.play(mac, then_connect=True)
        self.assertIsNone(error)
        self.assertEqual(mac.pressed, ['keystroke "k" using command down', f'keystroke "{URL}"', "key code 36"])
        self.assertEqual(mac.asked_front, 1)
        self.assertFalse(mac.killed)

    def test_a_late_window_is_waited_for_and_its_time_printed(self):
        error, out = self.play(Mac(window_at=14))
        self.assertIsNone(error)
        self.assertRegex(out, r"INFO  the window took 14\.\d s to appear")

    def test_no_window_in_time_fails(self):
        mac = Mac(window_at=None)
        out = self.fails(mac, "FAIL the window opens", "no window after 20.")
        self.assertIn("linecon (pid 77) is still running", out)
        self.assertTrue(mac.killed)

    def test_a_start_that_exits_fails_with_how_it_ended(self):
        out = self.fails(Mac(window_at=None, exits_at=2), "FAIL the window opens", "exit code 3")
        self.assertIn("exited: exit code 3", out)
        self.fails(Mac(window_at=None, exits_at=2, exit_code=-signal.SIGSEGV), "signal SIGSEGV")

    def test_a_window_that_stays_behind_fails_and_names_what_is_in_front(self):
        mac = Mac(in_front="Terminal")
        out = self.fails(mac, "FAIL the window comes to the front", "'Terminal' (pid 5)")
        self.assertIn("--- in front: Terminal (pid 5)", out)
        self.assertEqual(mac.asked_front, 1)

    def test_a_window_in_front_without_the_keyboard_fails(self):
        self.fails(Mac(keyboard="no"), "FAIL the window comes to the front", "has the keyboard: no")

    def test_a_prompt_from_macos_in_front_is_the_machines_fault(self):
        self.fails(Mac(in_front="SecurityAgent"), "macOS has 'SecurityAgent' in front", kind=Unusable)

    def test_no_accessibility_access_is_the_machines_fault(self):
        self.fails(Mac(access=False), "no Accessibility access", kind=Unusable)

    def test_a_silent_system_events_is_the_machines_fault(self):
        self.fails(Mac(silent="all"), "System Events did not answer within 120 s", kind=Unusable)

    def test_a_silent_linecon_fails(self):
        self.fails(Mac(silent="linecon"), "FAIL linecon did not answer System Events within 120 s")

    def test_no_finder_fails_and_types_nothing(self):
        mac = Mac(finder=False)
        self.fails(mac, "FAIL the finder opens with the keyboard in it", "role 'AXWindow'", then_connect=True)
        self.assertEqual(mac.pressed, ['keystroke "k" using command down'])

    def test_the_session_list_search_is_not_the_finder(self):
        mac = Mac(finder=False, element=("AXTextField", "Search sessions", ""))
        self.fails(mac, "FAIL the finder opens", "'Search sessions'", then_connect=True)

    def test_an_address_cut_short_fails_and_is_not_sent(self):
        mac = Mac(keeps=8)
        self.fails(mac, "FAIL the finder holds the whole address", "'raw://12' after", then_connect=True)
        self.assertNotIn("key code 36", mac.pressed)
        self.assertEqual(len(mac.pressed), 2)

    def test_every_new_step_can_be_broken_on_purpose(self):
        for name in ("the window opens", "the window comes to the front", "the finder opens with the keyboard in it",
                     "the finder holds the whole address"):
            error, _ = self.play(Mac(), then_connect=True, broken=name)
            self.assertIs(type(error), Failed)
            self.assertIn(f"FAIL {name}: (broken on purpose)", str(error))

    def explain(self, mac):
        mac_app.run.update(app=mac, started=0, stderr="/nonexistent", error_log="/nonexistent")
        out = io.StringIO()
        with mock.patch("subprocess.run", mac.run), mock.patch("time.sleep", mac.sleep), \
                mock.patch("time.time", lambda: mac.now), mock.patch.object(mac_app, "crash_reports", lambda _: []), \
                contextlib.redirect_stdout(out):
            mac_app.diagnose(mac, Steps())
        return out.getvalue()

    def test_a_failure_tells_the_front_program_windows_and_focus_but_not_the_text(self):
        out = self.explain(Mac(element=("AXTextField", "Password", "hunter2")))
        self.assertIn("--- in front: linecon (pid 77)", out)
        self.assertIn("--- windows: linecon0 / minimized: false", out)
        self.assertIn("--- keyboard focus: role 'AXTextField', name 'Password', 7 characters in it", out)
        self.assertNotIn("hunter2", out)

    def test_explaining_a_failure_never_raises_and_ends(self):
        for wrong in ({"silent": "all"}, {"silent": "linecon"}, {"access": False}):
            mac = Mac(**wrong)
            self.assertIn("could not be read", self.explain(mac))
            self.assertLess(mac.now, 120)


if __name__ == "__main__":
    unittest.main()
