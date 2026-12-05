import os
HELPER = None
try:
    import helper
    HELPER = helper.VALUE
except ImportError:
    pass


def verify_demo(repo_root, commit):
    return {"status": "PASS", "detail": "ok", "root": repo_root, "commit": commit, "helper": HELPER,
            "env": sorted(os.environ)}


def verify_wfo_state_serialization(repo_root, commit):
    return {"status": "PASS", "detail": "state ok", "failing_assertions": []}


def verify_wfo_ledger_coverage(repo_root, commit):
    raise RuntimeError("ledger boom")


def noisy(repo_root, commit):
    print("noise before")
    return {"status": "PASS", "n": 1}


def returns_list(repo_root, commit):
    return [1, 2]


def returns_error(repo_root, commit):
    return {"status": "ERROR", "detail": "reported error"}


def exits(repo_root, commit):
    import sys
    sys.exit(0)


def reads_extra(repo_root, commit):
    return {"extra": os.environ.get("X_EXTRA"), "keys": sorted(os.environ)}
