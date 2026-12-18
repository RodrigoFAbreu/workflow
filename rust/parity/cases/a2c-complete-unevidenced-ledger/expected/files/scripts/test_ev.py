import unittest

class T(unittest.TestCase):
    def test_ok(self):
        pass
    def test_bad(self):
        self.fail('nope')
