# state_writer: "publisher"
import workflow_fingerprint  # noqa: F401


def state_lock(repo_root):
    pass


def state_transaction(repo_root, mutator):
    pass


def verify_wfo_state_serialization(repo_root, commit):
    return {'status': 'FAIL', 'detail': 'broken', 'failing_assertions': ['a', 'b']}


def verify_wfo_ledger_coverage(repo_root, commit):
    return {'status': 'FAIL', 'detail': 'broken', 'failing_assertions': ['a', 'b']}
