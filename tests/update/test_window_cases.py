import sys
import tempfile
import unittest
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import self_update as su  # noqa: E402


class WindowSetup(unittest.TestCase):
    def test_install_is_portable_and_checks_for_updates(self):
        with tempfile.TemporaryDirectory() as d:
            old = Path(d) / "old"
            old.mkdir()
            (old / "linecon").write_bytes(b"old")
            case = su.Case("window-accept", Path(d), None, None, "k", [])
            su.window_install(case, old, "linecon")
            self.assertEqual((case.install / "linecon").read_bytes(), b"old")
            self.assertTrue((case.install / "linecon.portable").exists())
            self.assertEqual(
                (case.install / "linecon-data" / "config.toml").read_text(), "update_checks = true\n"
            )


class FeedCount(unittest.TestCase):
    def test_count_follows_release_list_requests_only(self):
        with tempfile.TemporaryDirectory() as d:
            dist = Path(d)
            (dist / "a.bin").write_bytes(b"x")
            releases = su.Releases()
            releases.add("c", dist)
            server = su.serve(releases)
            base = f"http://127.0.0.1:{server.server_port}"
            try:
                count = lambda: int(urllib.request.urlopen(f"{base}/_count/c").read())  # noqa: E731
                self.assertEqual(count(), 0)
                urllib.request.urlopen(f"{base}/c/releases").read()
                urllib.request.urlopen(f"{base}/c/files/a.bin").read()
                self.assertEqual(count(), 1)
                self.assertEqual(releases.strays("c"), [])
            finally:
                server.shutdown()
                server.server_close()


if __name__ == "__main__":
    unittest.main()
