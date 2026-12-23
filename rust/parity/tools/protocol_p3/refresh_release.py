#!/usr/bin/env python3
"""Refresh only the release-bearing verify input records; --check reports stale files."""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[4]
CASES = ROOT / 'rust/parity/cases'
# Case suffix, input file, record template. {release} alone is replaced.
CASESPEC = (
    ('record-crlf', 'case.json', '{"workflow_version":\r\n "{release}"}\r\n'),
    ('record-symlink', 'input/.workflow-manager/real.json', '{"workflow_version": "{release}"}'),
    ('record-version-space', 'case.json', '{"workflow_version": "{release} "}'),
    ('record-version-multibyte', 'case.json', '{"workflow_version": "{release}"}'),
    ('record-list', 'case.json', '["{release}"]'),
    ('record-str', 'case.json', '"{release}"'),
    ('unreadable-with-record', 'input/.workflow-manager/installation.json', '{"workflow_version": "{release}"}'),
)


def current_release():
    path = ROOT / 'rust/codegen/gen_workflow_protocol_tables.py'
    spec = importlib.util.spec_from_file_location('protocol_tables', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    constants, _ = module.g.constants(module.tree())
    release = constants['WORKFLOW_RELEASE'][0]
    if not re.fullmatch(r'[0-9][0-9.]*', release):
        raise ValueError(f'Unexpected Workflow release: {release!r}')
    return release


def refresh(cases=CASES, check=False):
    release = current_release()
    stale = []
    for suffix, name, template in CASESPEC:
        path = cases / ('protocol-p3-op-verify-' + suffix) / name
        data = path.read_bytes().decode()
        desired = release
        if suffix == 'record-version-multibyte':
            desired = chr(ord(release[0]) + ord('０') - ord('0')) + release[1:]
        # JSON-encoded text in case.json; raw bytes for input files.
        prefix, postfix = template.split('{release}')
        if name == 'case.json':
            prefix = json.dumps(prefix, ensure_ascii=False)[1:-1]
            postfix = json.dumps(postfix, ensure_ascii=False)[1:-1]
        # \d also matches the full-width digits.
        pattern = re.escape(prefix) + r'([\d.]+)' + re.escape(postfix)
        matches = list(re.finditer(pattern, data))
        if len(matches) != 1:
            raise ValueError(f'{path}: expected exactly one matching record, found {len(matches)}')
        match = matches[0]
        new = data[:match.start(1)] + desired + data[match.end(1):]
        if new != data:
            stale.append(path)
            if not check:
                path.write_bytes(new.encode())
    return stale


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    stale = refresh(check=args.check)
    for path in stale:
        print(path.relative_to(ROOT))
    return int(args.check and bool(stale))


if __name__ == '__main__':
    sys.exit(main())
