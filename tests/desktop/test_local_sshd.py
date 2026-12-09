import os
import tempfile
import unittest

import local_sshd


class FindTest(unittest.TestCase):
    def test_env_folder_wins(self):
        d = tempfile.mkdtemp()
        want = os.path.join(d, "sshd.exe")
        open(want, "w").close()
        old = os.environ.get("LINECON_OPENSSH_DIR")
        os.environ["LINECON_OPENSSH_DIR"] = d
        try:
            self.assertEqual(local_sshd.find("sshd"), want)
        finally:
            if old is None:
                del os.environ["LINECON_OPENSSH_DIR"]
            else:
                os.environ["LINECON_OPENSSH_DIR"] = old


if __name__ == "__main__":
    unittest.main()
