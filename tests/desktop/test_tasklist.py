import unittest

from tasklist import parse_tasklist

OUT = '''"linecon.exe","4120","Console","1","81,204 K"
"linecon-cli.exe","77","Console","1","9,000 K"
"notlinecon.exe","99","Console","1","9,000 K"
INFO: No tasks are running which match the specified criteria.
'''


class Tasklist(unittest.TestCase):
    def test_exact_image_name_only(self):
        self.assertEqual(parse_tasklist(OUT, "linecon.exe"), {4120})

    def test_case_is_ignored(self):
        self.assertEqual(parse_tasklist(OUT, "LINECON-CLI.EXE"), {77})

    def test_no_match_message_gives_nothing(self):
        self.assertEqual(parse_tasklist("INFO: No tasks are running.\n", "linecon.exe"), set())


if __name__ == "__main__":
    unittest.main()
