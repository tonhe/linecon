import unittest

from text_match import hits

TAG = "Not encrypted: everything on this session, passwords too, crosses the network in clear"


class Hits(unittest.TestCase):
    def test_the_tag_of_an_open_plain_tab_is_not_a_password_prompt(self):
        self.assertEqual(hits(["127.0.0.1", TAG, "not encrypted"], "password"), [])

    def test_the_real_prompt_is_found_next_to_the_tag(self):
        prompt = "127.0.0.1's password:"
        self.assertEqual(hits([TAG, prompt], "password"), [prompt])

    def test_case_is_ignored(self):
        self.assertEqual(hits(["Session ended"], "session ended"), ["Session ended"])


if __name__ == "__main__":
    unittest.main()
