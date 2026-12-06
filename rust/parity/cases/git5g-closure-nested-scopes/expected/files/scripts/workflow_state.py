def f():
    import a

class K:
    import b

try:
    import c
except ImportError:
    import d
