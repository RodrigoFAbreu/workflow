"""Ends a Python process that is about to use a network address outside this machine.

`install` adds an audit hook, which no later code can remove. It ends the process at once
instead of raising, because the Manager catches network errors and reports them. The harness
never records a run with this mark and exit status.
"""
import ipaddress
import os
import sys

#: Audit events that name a host or an address, and its position in their arguments.
EVENTS = {"socket.connect": 1, "socket.sendto": 1, "socket.sendmsg": 1, "socket.getaddrinfo": 0,
          "socket.gethostbyname": 0, "socket.gethostbyaddr": 0, "socket.getnameinfo": 0}


def is_loopback(host):
    if isinstance(host, (bytes, bytearray)):
        host = host.decode("ascii", "replace")
    if host in (None, "", "localhost"):
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def _hook(event, args):
    if event not in EVENTS:
        return
    target = args[EVENTS[event]]
    if isinstance(target, tuple):
        target = target[0]
    elif event in ("socket.connect", "socket.sendto", "socket.sendmsg"):
        return  # a Unix socket's path, or an already connected socket
    if not is_loopback(target):
        os.write(2, f"SETUP-FAILED: the network was used: {event} {target}\n".encode("utf-8", "replace"))
        os._exit(97)


def install():
    sys.addaudithook(_hook)
