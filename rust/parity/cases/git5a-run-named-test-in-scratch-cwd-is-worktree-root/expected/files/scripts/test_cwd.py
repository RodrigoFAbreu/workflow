import os, unittest
class C(unittest.TestCase):
    def test_cwd(self):
        self.assertTrue(os.path.isdir('scripts'))
