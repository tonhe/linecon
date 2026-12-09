"""Checks of the wait helper in mac_menus.py, run anywhere: python3 -m unittest test_mac_menus_wait
System Events answers -1728 ("Can't get window") while a window is mid-minimize, like -1719
for a missing menu. Both mean "not there yet", so wait_for keeps looking."""
import subprocess
import unittest
from unittest import mock

import mac_menus


def answers(*codes):
    """A stand-in for subprocess.run: each call returns the next (returncode, stdout, stderr)."""
    queue = list(codes)

    def run(*args, **kwargs):
        code, out, err = queue.pop(0)
        return subprocess.CompletedProcess(args, code, out, err)
    return run


CANT_GET = (1, "", 'execution error: Can\'t get window "w" of process "p". (-1728)')


class WaitForTest(unittest.TestCase):
    def test_a_window_not_found_yet_is_waited_for(self):
        run = answers(CANT_GET, CANT_GET, (0, "true\n", ""))
        with mock.patch("subprocess.run", run), mock.patch("time.sleep"):
            seen = mac_menus.wait_for(lambda: mac_menus.minimized(1, "w"), True)
        self.assertTrue(seen)

    def test_a_window_that_never_appears_fails_cleanly(self):
        run = answers(*[CANT_GET] * 100)
        clock = iter(range(0, 1000, 4))
        with mock.patch("subprocess.run", run), mock.patch("time.sleep"), \
                mock.patch("time.time", lambda: next(clock)):
            with self.assertRaises(mac_menus.Failed):
                mac_menus.wait_for(lambda: mac_menus.minimized(1, "w"), True, timeout=10)


if __name__ == "__main__":
    unittest.main()
