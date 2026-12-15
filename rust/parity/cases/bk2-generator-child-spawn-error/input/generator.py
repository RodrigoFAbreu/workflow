#!/usr/bin/env python3
import os
from pathlib import Path
import sys

action = sys.argv[1]
file, page = Path('docs/backlog.yaml'), Path('docs/ROADMAP.md')
digest = os.environ['WORKFLOW_BACKLOG_SHA256']
line = f'<!-- backlog-sha256: {digest} -->'.encode()
if action == 'error':
    os.write(1, b'  out ')
    os.write(2, b'err \xff\n')
    sys.exit(17)
if action == 'signal':
    os.kill(os.getpid(), 15)
if action == 'empty-error':
    sys.exit(3)
if action == 'change':
    file.write_text('mutated')
    page.write_text('mutated')
elif action == 'removed-file':
    file.unlink()
elif action == 'mode-error':
    file.chmod(0o600)
    page.chmod(0o600)
    sys.exit(7)
elif action == 'error-directory':
    if page.is_file():
        page.unlink()
    page.mkdir()
    (page / 'child').write_text('partial')
    sys.exit(9)
elif action == 'error-link':
    file.unlink()
    file.symlink_to('target')
    page.unlink(missing_ok=True)
    page.symlink_to('target')
    sys.exit(7)
elif action == 'mode-success':
    file.chmod(0o600)
    page.write_bytes(line)
    page.chmod(0o751)
elif action == 'no-page':
    page.unlink(missing_ok=True)
elif action == 'directory':
    page.mkdir()
elif action == 'page-permission':
    page.write_bytes(line)
    page.chmod(0)
elif action == 'copied':
    pass
else:
    data = {
        'ok': b'generated\n' + line + b'\nfooter\n',
        'eof': b'generated\n' + line,
        'only': line,
        'no-marker': b'generated',
        'twice': line + b'\n' + line,
        'crlf': line + b'\r\n',
        'bad-digest': line.replace(digest.encode(), b'0' * 64),
    }[action]
    page.write_bytes(data)
