import unittest

from psparse import parse_ps

OUT = """  412 /tmp/lc-a/linecon
  977 /tmp/lc-a/linecon --restarted
 1203 /tmp/lc-a/linecon-cli
 1500 /tmp/lc-b/linecon
 1501 /tmp/lc-a/linecon-data/linecon
 1600 /usr/bin/grep /tmp/lc-a/linecon
"""


class PsParse(unittest.TestCase):
    def test_exact_program_path_only(self):
        self.assertEqual(parse_ps(OUT, "/tmp/lc-a/linecon"), {412, 977})

    def test_other_folder_is_another_program(self):
        self.assertEqual(parse_ps(OUT, "/tmp/lc-b/linecon"), {1500})

    def test_no_match_gives_nothing(self):
        self.assertEqual(parse_ps(OUT, "/tmp/lc-c/linecon"), set())

    def test_junk_lines_are_skipped(self):
        self.assertEqual(parse_ps("\nPID COMMAND\nabc /tmp/x/linecon\n", "/tmp/x/linecon"), set())


if __name__ == "__main__":
    unittest.main()
