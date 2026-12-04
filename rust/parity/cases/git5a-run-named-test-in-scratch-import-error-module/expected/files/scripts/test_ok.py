import os, sys, unittest

class OkTest(unittest.TestCase):
    def test_pass(self):
        self.assertTrue(True)
    def test_pass_two(self):
        self.assertEqual(1, 1)
    def test_fail(self):
        self.assertEqual(1, 2)
    def test_error(self):
        raise RuntimeError("boom")
    def test_skip(self):
        self.skipTest("later")
    def test_noise(self):
        print("noise on stdout")
        sys.stderr.write("noise on stderr\n")
    def test_exit_list(self):
        print("[1, 2]"); sys.stdout.flush(); os._exit(0)
    def test_exit_scalar(self):
        print("5"); sys.stdout.flush(); os._exit(0)
    def test_exit_garbage(self):
        print("garbage"); sys.stdout.flush(); os._exit(0)
    def test_exit_silent(self):
        sys.stderr.write("boom\n"); sys.stderr.flush(); os._exit(3)
    def test_exit_truthy_detail(self):
        print('{"ok": 1, "detail": [1, 2]}'); sys.stdout.flush(); os._exit(0)
    def test_exit_falsy_no_detail(self):
        print('{"ok": 0}'); sys.stdout.flush(); os._exit(0)
    def test_exit_unicode(self):
        sys.stdout.buffer.write("\u00e9\u65e5\n".encode() + b'{"ok": true, "detail": "caf\\u00e9"}\n'); sys.stdout.flush(); os._exit(0)
    def test_exit_nonutf8(self):
        sys.stdout.buffer.write(b"\xff\xfe\n"); sys.stdout.flush(); os._exit(0)
    def test_exit_blank_lines(self):
        print('{"ok": true, "detail": "x"}'); print(""); print("   "); sys.stdout.flush(); os._exit(0)

class AllPass(unittest.TestCase):
    def test_a(self): pass
    def test_b(self): pass

class Helper(unittest.TestCase):
    def test_import(self):
        import helper_mod
        self.assertEqual(helper_mod.VALUE, 7)

def test_function_not_a_case():
    pass
