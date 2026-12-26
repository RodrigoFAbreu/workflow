#!/usr/bin/env python3
"""Records which servers CPython 3.14 (`ssl.create_default_context`, OpenSSL) trusts.

Writes testdata/tls/trust.txt: certificate stores, the certificates that a server sends, and
Python's answer. src/https/tests/trust.rs asks the Rust client the same.

    python3 tools/gen_trust_table.py --write | --check

--write makes new certificates (it needs the `openssl` command); their keys are thrown away, but
for the server's, which is testdata/tls/test-only-server.key.pem. --check asks Python again
about the committed ones. Both need OPENSSL: another version can answer otherwise, or refuse to send
an odd certificate at all, so --check then says so and checks nothing. Nothing leaves 127.0.0.1.

`cert NUMBER BASE64` is a certificate. A record is `case NAME`, `host NAME`, `python ANSWER`,
`file PARTS` (SSL_CERT_FILE), any number of `dir NAME PARTS` (a file in SSL_CERT_DIR) and
`server PARTS` (what the server sends). A part is the number of a certificate, with `/WORD` for
one whose PEM label is `WORD CERTIFICATE`, `=BASE64` for a text, or `text` or `junk` for what TEXT
and JUNK hold. A file in SSL_CERT_DIR can also be `folder` or `dangling`, a link to nothing.
"""
import base64
import hashlib
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "testdata/tls/trust.txt"
KEY = OUT.with_name("test-only-server.key.pem")
OPENSSL = "3.5.10"
HOST = "localhost"
PAST, OLD, NEW, FUTURE = "20000101000000Z", "20010101000000Z", "29900101000000Z", "29991231235959Z"
ALWAYS = PAST, FUTURE
EXPIRED, EARLY = (PAST, OLD), (NEW, FUTURE)
TEXT = "# A comment\n=====\n"
JUNK = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"


# ---------------------------------------------------------------- DER

def tlv(tag, *parts):
    body = b"".join(parts)
    size = len(body)
    length = size.to_bytes((size.bit_length() + 7) // 8, "big")
    return bytes([tag]) + (bytes([size]) if size < 128 else bytes([0x80 | len(length)]) + length) + body


def seq(*parts):
    return tlv(0x30, *parts)


def integer(value):
    return tlv(2, value.to_bytes(value.bit_length() // 8 + 1, "big"))


def oid(text):
    first, second, *rest = map(int, text.split("."))
    out = bytearray([first * 40 + second])
    for arc in rest:
        groups = [arc & 127]
        while arc := arc >> 7:
            groups.append(arc & 127 | 128)
        out += bytes(reversed(groups))
    return tlv(6, bytes(out))


def bits(data, unused=0):
    return tlv(3, bytes([unused]), data)


TRUE = tlv(1, b"\xff")


def name(text, tag=0x0c):
    """A name of one CN; an empty name for an empty text."""
    return seq(tlv(0x31, seq(oid("2.5.4.3"), tlv(tag, text.encode())))) if text else seq()


def time(text):
    return tlv(0x17, text[2:].encode()) if text[:4] < "2050" else tlv(0x18, text.encode())


# --------------------------------------------------------------- keys

class Key:
    def __init__(self, folder, label, *options, path=None):
        self.path = path or folder / f"{label}.key"
        if not path:
            subprocess.run(["openssl", "genpkey", *options, "-out", self.path], check=True, capture_output=True)
        self.spki = subprocess.run(["openssl", "pkey", "-in", self.path, "-pubout", "-outform", "DER"],
                                   check=True, capture_output=True).stdout
        self.id = hashlib.sha1(self.spki).digest()
        self.rsa = "rsa" in str(options).lower()

    def sign(self, data, digest="sha256"):
        return subprocess.run(["openssl", "dgst", f"-{digest}", "-sign", self.path], input=data, check=True,
                              capture_output=True).stdout


ECDSA = {"sha256": "1.2.840.10045.4.3.2", "sha1": "1.2.840.10045.4.1", "sha384": "1.2.840.10045.4.3.3"}
RSA_SHA256 = seq(oid("1.2.840.113549.1.1.11"), tlv(5))

# --------------------------------------------------------- extensions

SIGN, CRL, DIGITAL, AGREE, ENCIPHER = 0x04, 0x02, 0x80, 0x08, 0x20
SERVER_AUTH, CLIENT_AUTH, ANY_USE = "1.3.6.1.5.5.7.3.1", "1.3.6.1.5.5.7.3.2", "2.5.29.37.0"


def ext(number, value, critical=False):
    number = number if "." in number else f"2.5.29.{number}"
    return seq(oid(number), TRUE if critical else b"", tlv(4, value))


def basic(ca=True, length=None, critical=True):
    return ext("19", seq(TRUE if ca else b"", b"" if length is None else integer(length)), critical)


def usage(value, critical=True):
    unused = (value & -value).bit_length() - 1 if value else 0
    return ext("15", bits(bytes([value]) if value else b"", unused), critical)


def extended(*uses):
    return ext("37", seq(*map(oid, uses)))


def key_id(value, critical=False):
    return ext("14", tlv(4, value), critical)


def authority(value=None, issuer=None, serial=None, critical=False):
    parts = [b"" if value is None else tlv(0x80, value)]
    if issuer is not None:
        parts += [tlv(0xa1, tlv(0xa4, issuer)), tlv(0x82, integer(serial)[2:])]
    return ext("35", seq(*parts), critical)


def dns(text):
    return tlv(0x82, text.encode())


def names(*entries, critical=False):
    return ext("17", seq(*entries), critical)


LOCAL = names(dns(HOST), tlv(0x87, bytes([127, 0, 0, 1])))


def limits(permitted=(), excluded=(), critical=True):
    trees = [tlv(tag, *(seq(base) for base in bases)) for tag, bases in ((0xa0, permitted), (0xa1, excluded)) if bases]
    return ext("30", seq(*trees), critical)


# ------------------------------------------------------- certificates

class Cert:
    def __init__(self, subject, key, issuer=None, dates=ALWAYS, extensions=(), version=3, serial=None, digest="sha256",
                 inner=None, unique=b"", authority_name=None, issuer_name=None):
        """`issuer` is a certificate, or none for a self-signed one; `serial` a number or an INTEGER."""
        self.subject = subject if isinstance(subject, bytes) else name(subject)
        self.key = key
        self.serial = serial or int.from_bytes(os.urandom(8), "big") | 1
        signer = issuer.key if issuer else key
        algorithm = RSA_SHA256 if signer.rsa else seq(oid(ECDSA[digest]))
        body = seq(tlv(0xa0, integer(version - 1)) if version > 1 else b"", serial if isinstance(serial, bytes) else integer(self.serial), inner or algorithm,
                   issuer_name or (issuer.subject if issuer else self.subject), seq(*map(time, dates)), self.subject, key.spki,
                   unique, tlv(0xa3, seq(*extensions)) if extensions else b"")
        self.issuer = issuer
        self.der = seq(body, algorithm, bits(signer.sign(body, digest)))
        self.issued_by = issuer_name or (issuer.subject if issuer else self.subject)



def pem(der, label="CERTIFICATE"):
    text = base64.b64encode(der).decode()
    lines = [text[at:at + 64] for at in range(0, len(text), 64)]
    return "\n".join([f"-----BEGIN {label}-----", *lines, f"-----END {label}-----\n"])


def ca(subject, key, issuer=None, *, use=SIGN | CRL, constraints=basic(), skid=True, akid=None, more=(), **fields):
    """An authority. `use`, `constraints`, `skid` and `akid` may be other extensions, or None for none."""
    extensions = [constraints, usage(use) if isinstance(use, int) else use,
                  key_id(key.id, skid == "critical") if skid in (True, "critical") else skid,
                  authority(issuer.key.id) if akid is None and issuer else akid or None, *more]
    return Cert(subject, key, issuer, extensions=[e for e in extensions if e], **fields)


def leaf(key, issuer=None, *, subject="server", use=DIGITAL, constraints=basic(False), eku=extended(SERVER_AUTH), san=LOCAL,
         skid=True, akid=None, more=(), **fields):
    return ca(subject, key, issuer, use=use, constraints=constraints, skid=skid, akid=akid, more=[e for e in (eku, san, *more) if e],
              **fields)


def hash_name(cert):
    done = subprocess.run(["openssl", "x509", "-noout", "-subject_hash"], input=pem(cert.der).encode(), check=True, capture_output=True)
    return done.stdout.decode().strip()


def cases(folder):
    curve = ("-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256")
    keys = [Key(folder, f"k{number}", *curve) for number in range(9)]
    root_key, middle_key, other_key, third_key = keys[:4]
    server = Key(folder, "server", path=KEY)
    root, middle = ca("Root", root_key), None
    middle = ca("Middle", middle_key, root)
    good = leaf(server, middle)
    found, certs = [], {}

    def part(what):
        if isinstance(what, str):
            return what if what in ("text", "junk", "folder", "dangling") else "=" + base64.b64encode(what.encode()).decode()
        cert, label = what if isinstance(what, tuple) else (what, "")
        return certs.setdefault(cert.der, str(len(certs) + 1)) + label

    def case(label, sent, store=(root,), host=HOST, dirs=None):
        assert label not in [record[0] for record in found], label
        dirs = {name: part(cert) for name, cert in (dirs or {}).items()}
        found.append((label, host, " ".join(map(part, store)), dirs, " ".join(map(part, sent))))

    def middles(label, subject="Middle", **fields):
        """An authority between the root and the server."""
        between = ca(subject, middle_key, root, **fields)
        case(f"middle-{label}", [leaf(server, between), between])

    def roots(label, key=root_key, **fields):
        """An authority in the store that signed the server's certificate."""
        top = ca("Root", key, **fields)
        case(f"root-{label}", [leaf(server, top)], [top])

    def leaves(label, host=HOST, **fields):
        case(f"server-{label}", [leaf(server, root, **fields)], host=host)

    case("plain", [good, middle])
    case("plain-by-address", [good, middle], host="127.0.0.1")
    case("one-step", [leaf(server, root)])
    case("middle-not-sent", [good])
    case("root-sent-too", [good, middle, root])
    case("unknown-root", [good, middle], [ca("Root", other_key)])
    case("unknown-root-sent-too", [good, middle, root], [ca("Root", other_key)])
    case("empty-store", [good, middle], [])
    second = ca("Second", other_key, middle)
    case("order-wrong", [leaf(server, second), middle, second])
    case("order-wrong-and-root", [leaf(server, second), root, middle, second])
    case("unrelated-sent-too", [good, ca("Else", third_key), middle])

    for label, fields in {
        "no-key-id": {"skid": None}, "no-authority-key-id": {"akid": False},
        "authority-key-id-critical": {"akid": authority(root_key.id, critical=True)},
        "key-id-critical": {"skid": "critical"},
        "authority-key-id-of-another": {"akid": authority(other_key.id)},
        "authority-key-id-empty": {"akid": ext("35", seq())},
        "basic-constraints-not-critical": {"constraints": basic(critical=False)},
        "no-basic-constraints": {"constraints": None}, "not-an-authority": {"constraints": basic(False)},
        "path-length-zero": {"constraints": basic(length=0)},
        "no-key-usage": {"use": None}, "key-usage-without-signing": {"use": DIGITAL},
        "key-usage-empty": {"use": 0}, "key-usage-not-critical": {"use": usage(SIGN, False)},
        "expired": {"dates": EXPIRED}, "not-yet-valid": {"dates": EARLY},
        "for-clients-only": {"more": [extended(CLIENT_AUTH)]}, "for-servers": {"more": [extended(SERVER_AUTH)]},
        "for-any-use": {"more": [extended(ANY_USE)]}, "for-clients-and-servers": {"more": [extended(CLIENT_AUTH, SERVER_AUTH)]},
        "names-permitted": {"more": [limits([dns(HOST), tlv(0x87, bytes([127, 0, 0, 0, 255, 0, 0, 0]))])]},
        "names-other-permitted": {"more": [limits([dns("other.test")])]},
        "names-excluded": {"more": [limits(excluded=[dns(HOST)])]},
        "names-excluded-not-critical": {"more": [limits(excluded=[dns(HOST)], critical=False)]},
        "directory-names-permitted": {"more": [limits([tlv(0xa4, name("server"))])]},
        "directory-names-other-permitted": {"more": [limits([tlv(0xa4, name("other"))])]},
        "unknown-critical-extension": {"more": [ext("1.2.3.4", b"\5\0", True)]},
        "unknown-extension": {"more": [ext("1.2.3.4", b"\5\0")]},
        "policies-critical": {"more": [ext("32", seq(seq(oid("2.5.29.32.0"))), True)]},
        "extension-twice": {"more": [usage(SIGN)]},
        "unknown-extension-twice": {"more": [ext("1.2.3.4", b"\5\0")] * 2},
        "sha1": {"digest": "sha1"}, "sha384": {"digest": "sha384"},
        "algorithms-differ": {"inner": seq(oid(ECDSA["sha384"]))},
        "unique-id": {"unique": tlv(0x82, b"\0a")},
        "netscape-server-only": {"more": [ext("2.16.840.1.113730.1.1", bits(b"\x40", 6))]},
        "alternative-names-empty": {"more": [names()]},
        "proxy-certificate": {"more": [ext("1.3.6.1.5.5.7.1.14", seq(seq(oid("1.3.6.1.5.5.7.21.1"))))]},
        "path-length-negative": {"constraints": ext("19", seq(TRUE, tlv(2, b"\xff")), True)},
        "key-id-malformed": {"skid": ext("14", b"\4\5a")},
        "distribution-points-malformed": {"more": [ext("31", b"\4\5a")]},
        "policies-malformed": {"more": [ext("32", b"\4\5a")]},
        "policy-constraints-critical": {"more": [ext("36", seq(tlv(0x80, b"\0")), True)]},
    }.items():
        middles(label, **fields)
        if not label.startswith("authority-key-id-of"):
            roots(label, **fields)
    for label, fields in {
        "path-length-without-key-usage": {"constraints": basic(length=0), "use": None},
        "no-key-usage-nor-basic-constraints": {"constraints": None, "use": None},
        "version-1": {"version": 1, "constraints": None, "use": None, "skid": None, "akid": False},
        "version-1-with-extensions": {"version": 1}, "version-2-with-extensions": {"version": 2},
        "no-key-ids": {"skid": None, "akid": False},
    }.items():
        middles(label, **fields)
        roots(label, **fields)
    middles("key-id-twice", more=[key_id(middle_key.id)])
    roots("key-id-twice", more=[key_id(root_key.id)])
    roots("with-authority-key-id", akid=authority(root_key.id))
    short = Key(folder, "short", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:1024")
    roots("rsa-1024", short)
    roots("rsa-2048", Key(folder, "long", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"))
    for length in (0, 1):
        top = ca("Root", root_key, constraints=basic(length=length))
        case(f"root-path-length-{length}", [good, middle], [top])
    narrow = ca("Middle", middle_key, root, constraints=basic(length=0))
    below = ca("Second", other_key, narrow)
    case("middle-path-length-exceeded", [leaf(server, below), below, narrow])
    renewed = ca("Middle", other_key, narrow)
    case("middle-path-length-self-issued", [leaf(server, renewed), renewed, narrow])
    renewed = ca("Root", other_key, root)
    case("root-with-a-new-key", [leaf(server, renewed), renewed])

    # Parts of a certificate that are not what they must be.
    other = [dns(HOST), tlv(0x87, bytes([127, 0, 0, 1]))]
    point = tlv(0xa0, tlv(0xa0, tlv(0x86, b"http://ca.test/")))
    parts = {
        "distribution-points": [ext("31", seq(seq(point), seq(tlv(0xa2, tlv(0xa4, name("Root"))))))],
        "distribution-points-of-another-kind": [ext("31", seq(tlv(4, b"a")))],
        "distribution-point-empty": [ext("31", seq(seq()))],
        "names-constrained-by-another-kind": [ext("30", seq(tlv(4, b"a")))],
        "address-blocks-malformed": [ext("1.3.6.1.5.5.7.1.7", b"\4\1a")],
        "system-numbers-malformed": [ext("1.3.6.1.5.5.7.1.8", b"\4\1a")],
    }
    kinds = {
        "other-name": tlv(0xa0, oid("1.3.6.1.4.1.311.20.2.3"), tlv(0xa0, tlv(0x0c, b"a"))),
        "directory-name": tlv(0xa4, name("a")), "registered-id": tlv(0x88, oid("1.2.3")[2:]),
        "other-name-malformed": tlv(0xa0, b"zz"), "directory-name-malformed": tlv(0xa4, b"\4\1a"),
        "registered-id-malformed": tlv(0x88, b"\x80"), "unknown-kind": tlv(0x8f, b"a"),
    }
    for label, more in parts.items():
        middles(label, more=more)
        roots(label, more=more)
        leaves(label, more=more)
    for label, entry in kinds.items():
        middles(f"names-with-{label}", more=[names(*other, entry)])
        roots(f"names-with-{label}", more=[names(*other, entry)])
        leaves(f"names-with-{label}", san=names(*other, entry))
    for label, value in {"malformed": b"\x2b\x80", "empty": b""}.items():
        uses = ext("37", seq(oid(SERVER_AUTH), tlv(6, value)))
        middles(f"extended-key-usage-identifier-{label}", more=[uses])
        roots(f"extended-key-usage-identifier-{label}", more=[uses])
        leaves(f"extended-key-usage-identifier-{label}", eku=uses)
    for label, value in {"with-a-zero-too-much": b"\0\5", "empty": b""}.items():
        middles(f"path-length-{label}", constraints=ext("19", seq(TRUE, tlv(2, value)), True))
        roots(f"path-length-{label}", constraints=ext("19", seq(TRUE, tlv(2, value)), True))
    # OpenSSL sends no certificate with a serial number or a name that it cannot read: the store's only.
    for label, value in {"with-a-zero-too-much": b"\0\1", "with-ones-too-much": b"\xff\x80", "empty": b"", "negative": b"\x80\1"}.items():
        roots(f"serial-{label}", serial=tlv(2, value))
        case(f"root-serial-{label}-and-another", [good, middle], [ca("Else", other_key, serial=tlv(2, value)), root])
    for label, (kind, value) in {"enumerated": (0x0a, b"1"), "general-string": (0x1b, b"A"), "visible-string": (0x1a, b"A"),
                                 "numeric-string": (0x12, b"1 2"), "utf-8-malformed": (0x0c, b"\xff")}.items():
        top = ca(seq(tlv(0x31, seq(oid("2.5.4.3"), tlv(kind, value)))), root_key)
        case(f"file-with-a-name-as-{label}", [good, middle], [top, root])
    # Values that are no text but may stand in a name.
    for label, value in {"bit-string": bits(b"a"), "sequence": seq(b"a")}.items():
        odd = seq(tlv(0x31, seq(oid("2.5.4.3"), value)))
        top = ca(odd, root_key)
        case(f"file-with-a-name-as-{label}", [good, middle], [top, root])
        case(f"file-with-a-name-as-{label}-and-junk", [good, middle], [top, root, "junk"])
        case(f"file-with-a-name-as-{label}-of-the-authority", [leaf(server, top)], [top, root])
        case(f"file-with-a-name-as-{label}-of-the-highest-authority", [good, ca("Middle", middle_key, top)], [top, ca("Else", other_key)])
        case(f"directory-with-a-name-as-{label}-too", [good, middle], [], dirs={f"{hash_name(root)}.0": pem(root.der) + pem(top.der)})
        case(f"unrelated-sent-with-a-name-as-{label}", [good, middle, top])
    hollow = seq(tlv(0x31))
    top = ca(hollow, root_key)
    case("root-name-of-an-empty-part", [leaf(server, top)], [top])
    middles("name-of-an-empty-part", subject=hollow)
    leaves("name-of-an-empty-part", subject=hollow)

    # Constraints on what stands in the server's subject.
    mail = seq(tlv(0x31, seq(oid("1.2.840.113549.1.9.1"), tlv(0x16, b"a@mail.test"))))
    address = names(tlv(0x87, bytes([127, 0, 0, 1])))
    for label, limit, fields in (
        ("mail-excluded", limits(excluded=[tlv(0x81, b"mail.test")]), {"subject": mail}),
        ("mail-other-permitted", limits([tlv(0x81, b"else.test")]), {"subject": mail}),
        ("mail-permitted", limits([tlv(0x81, b"mail.test")]), {"subject": mail}),
        ("mail-permitted-and-none", limits([tlv(0x81, b"mail.test")]), {}),
        ("common-name-excluded", limits(excluded=[dns("evil.test")]), {"subject": "evil.test", "san": address}),
        ("common-name-other-permitted", limits([dns("good.test")]), {"subject": "evil.test", "san": address}),
        ("common-name-excluded-with-names", limits(excluded=[dns("evil.test")]), {"subject": "evil.test"}),
    ):
        between, top = ca("Middle", middle_key, root, more=[limit]), ca("Root", root_key, more=[limit])
        case(f"middle-constrains-{label}", [leaf(server, between, **fields), between], host="127.0.0.1")
        case(f"root-constrains-{label}", [leaf(server, top, **fields)], [top], host="127.0.0.1")

    # A chain that leaves out one of the authorities would do.
    for label, more in {"": [], "-with-constraints": [limits([dns("other.test")])]}.items():
        renewed = ca("Root", other_key, root, more=more)
        case(f"root-renewed-but-not-the-signer{label}", [leaf(server, root, akid=authority(other_key.id)), renewed])
    aside = ca("Aside", third_key, root, akid=authority(other_key.id))
    case("middle-not-of-the-renewed-root", [leaf(server, aside), aside, ca("Root", other_key, root)])

    # The server's own certificate.
    for label, fields in {
        "no-key-id": {"skid": None}, "no-authority-key-id": {"akid": False},
        "authority-by-serial-only": {"akid": authority(None, root.issued_by, root.serial)},
        "authority-by-serial-too": {"akid": authority(root_key.id, root.issued_by, root.serial)},
        "authority-of-another-serial": {"akid": authority(root_key.id, root.issued_by, root.serial + 1)},
        "authority-of-another-name": {"akid": authority(root_key.id, name("Else"), root.serial)},
        "expired": {"dates": EXPIRED}, "not-yet-valid": {"dates": EARLY},
        "no-extended-key-usage": {"eku": None}, "for-clients-only": {"eku": extended(CLIENT_AUTH)},
        "for-any-use": {"eku": extended(ANY_USE)}, "extended-key-usage-empty": {"eku": extended()},
        "no-key-usage": {"use": None}, "no-basic-constraints": {"constraints": None},
        "basic-constraints-not-critical": {"constraints": basic(False, critical=False)},
        "path-length": {"constraints": basic(False, 0)},
        "key-usage-signs-certificates": {"use": DIGITAL | SIGN}, "key-usage-signs-only-certificates": {"use": SIGN},
        "key-usage-signs-revocations": {"use": CRL}, "key-usage-agreement": {"use": AGREE}, "key-usage-encipherment": {"use": ENCIPHER},
        "key-usage-commitment": {"use": 0x40}, "key-usage-empty": {"use": 0},
        "is-an-authority": {"constraints": basic(), "use": SIGN | DIGITAL},
        "version-1": {"version": 1, "constraints": None, "use": None, "skid": None, "akid": False, "eku": None, "san": None},
        "no-subject": {"subject": ""}, "no-subject-names-critical": {"subject": "", "san": names(dns(HOST), critical=True)},
        "unknown-critical-extension": {"more": [ext("1.2.3.4", b"\5\0", True)]},
        "netscape-client-only": {"more": [ext("2.16.840.1.113730.1.1", bits(b"\x80", 7))]},
        "netscape-server": {"more": [ext("2.16.840.1.113730.1.1", bits(b"\x40", 6))]},
        **{f"netscape-server-and-authority-{value:02x}{label}": {"more": [ext("2.16.840.1.113730.1.1", bits(bytes([value]), unused))], **other}
           for value, unused in ((0x44, 2), (0x42, 1), (0x41, 0), (0xc4, 2), (0x48, 3))
           for label, other in {"": {"use": None, "constraints": None}, "-with-key-usage": {"constraints": None},
                                "-with-basic-constraints": {"use": None}}.items()},
        "proxy-certificate": {"more": [ext("1.3.6.1.5.5.7.1.14", seq(seq(oid("1.3.6.1.5.5.7.21.1"))))]},
        "distribution-points-malformed": {"more": [ext("31", b"\4\5a")]},
        "algorithms-differ": {"inner": seq(oid(ECDSA["sha384"]))}, "sha1": {"digest": "sha1"},
        "issuer-in-capitals": {"issuer_name": name("ROOT")}, "issuer-as-printable-string": {"issuer_name": name("Root", 0x13)},
    }.items():
        leaves(label, **fields)
    for label, host, fields in (
        ("other-name", HOST, {"san": names(dns("other.test"))}), ("no-names", HOST, {"san": None, "subject": HOST}),
        ("names-empty", HOST, {"san": names(), "subject": HOST}),
        ("wildcard", "a.example.test", {"san": names(dns("*.example.test"))}),
        ("wildcard-two-labels", "a.b.example.test", {"san": names(dns("*.example.test"))}),
        ("wildcard-no-label", "example.test", {"san": names(dns("*.example.test"))}),
        ("wildcard-top", "example.test", {"san": names(dns("*.test"))}),
        ("wildcard-part", "ab.example.test", {"san": names(dns("a*.example.test"))}),
        ("wildcard-for-an-underline", "a_b.example.test", {"san": names(dns("*.example.test"))}),
        ("wildcard-for-an-underline-first", "_a.example.test", {"san": names(dns("*.example.test"))}),
        ("wildcard-under-an-underline", "a.b_c.test", {"san": names(dns("*.b_c.test"))}),
        ("name-with-an-underline", "a_b.example.test", {"san": names(dns("*.example.test"), dns("A_b.example.test"))}),
        ("name-in-capitals", HOST, {"san": names(dns("LOCALHOST"))}),
        ("name-with-a-dot", HOST, {"san": names(dns(HOST + "."))}),
        ("host-with-a-dot", HOST + ".", {}),
        ("address-as-a-name", "127.0.0.1", {"san": names(dns("127.0.0.1"))}),
        ("other-address", "127.0.0.1", {"san": names(tlv(0x87, bytes([127, 0, 0, 2])))}),
    ):
        leaves(label, host, **fields)

    # The server's certificate is itself in the store.
    alone = leaf(server)
    case("self-signed", [alone])
    case("self-signed-in-store", [alone], [alone])
    case("self-signed-in-store-other-name", [alone], [alone], host="other.test")
    for label, fields in {
        "expired": {"dates": EXPIRED}, "not-yet-valid": {"dates": EARLY}, "no-key-usage": {"use": None},
        "no-key-ids": {"skid": None}, "no-basic-constraints": {"constraints": None},
        "no-extensions-but-names": {"use": None, "skid": None, "constraints": None, "eku": None},
        "key-usage-signs-certificates": {"use": SIGN | DIGITAL}, "for-clients-only": {"eku": extended(CLIENT_AUTH)},
        "key-usage-signs-certificates-no-basic-constraints": {"use": SIGN | DIGITAL, "constraints": None},
        "an-authority": {"constraints": basic(), "use": SIGN | DIGITAL},
        "unknown-critical-extension": {"more": [ext("1.2.3.4", b"\5\0", True)]},
        "version-1": {"version": 1, "constraints": None, "use": None, "skid": None, "eku": None, "san": None, "subject": HOST},
    }.items():
        own = leaf(server, **fields)
        case(f"self-signed-in-store-{label}", [own], [own])
    case("self-signed-another-in-store", [leaf(server)], [alone])
    case("self-signed-its-authority-in-store", [leaf(server, akid=authority(server.id))], [ca("server", server)])
    issued = leaf(server, middle)
    case("server-in-store-authority-unknown", [issued], [issued])
    case("server-in-store-and-its-root", [issued, middle], [issued, root])
    case("server-in-store-other-name", [issued], [issued], host="other.test")
    # Another server's certificate is in the store, and its key signed this one.
    signer = leaf(middle_key, subject="Signer", san=names(dns("internal.test")))
    case("signed-by-a-server-in-store", [leaf(server, signer)], [signer])
    signer = leaf(middle_key, subject="Signer", san=names(dns("internal.test")), use=None)
    case("signed-by-a-server-in-store-no-key-usage", [leaf(server, signer)], [signer])
    signer = leaf(middle_key, subject="Signer", san=names(dns("internal.test")), use=SIGN)
    case("signed-by-a-server-in-store-that-signs", [leaf(server, signer)], [signer])

    # Several certificates for one name.
    old = ca("Root", root_key, dates=EXPIRED)
    case("root-renewed", [good, middle], [root, old])
    case("root-renewed-old-first", [good, middle], [old, root])
    case("root-renewed-old-sent", [good, middle, old], [root])
    case("root-old-in-store-new-sent", [good, middle, root], [old])
    early = ca("Root", root_key, dates=EARLY)
    case("root-renewed-too-early", [good, middle], [early, root])
    case("root-old-and-one-too-early", [good, middle], [old, early])
    namesake = ca("Root", other_key)
    case("roots-of-one-name", [good, middle], [namesake, root])
    case("roots-of-one-name-other-order", [good, middle], [root, namesake])
    blind = leaf(server, root, akid=False)
    case("roots-of-one-name-no-key-id", [blind], [namesake, root])
    broken = ca("Root", root_key, constraints=basic(critical=False))
    case("roots-of-one-key-one-unfit", [good, middle], [broken, root])
    case("roots-of-one-key-one-unfit-other-order", [good, middle], [root, broken])
    mute = ca("Root", root_key, use=DIGITAL)
    case("roots-of-one-key-one-cannot-sign", [good, middle], [mute, root])
    top = ca("Top", third_key)
    crossed = ca("Root", root_key, top)
    case("cross-signed-sent", [good, middle, crossed], [top])
    case("cross-signed-sent-own-root-in-store", [good, middle, crossed], [root])
    case("cross-signed-sent-old-root-in-store", [good, middle, crossed], [top, old])
    case("cross-signed-in-store", [good, middle], [crossed])
    case("cross-signed-in-store-expired", [good, middle], [ca("Root", root_key, top, dates=EXPIRED)])
    case("cross-signed-in-store-top-expired", [good, middle], [crossed, ca("Top", third_key, dates=EXPIRED)])
    case("middle-in-store", [good], [middle])
    case("middle-in-store-and-sent", [good, middle], [middle])
    case("middle-in-store-expired-good-sent", [good, middle], [ca("Middle", middle_key, root, dates=EXPIRED), root])
    case("middle-in-store-no-authority-key-id", [good], [ca("Middle", middle_key, root, akid=False)])
    for label, fields in {"expired": {"dates": EXPIRED}, "not-an-authority": {"constraints": basic(False)},
                          "cannot-sign": {"use": DIGITAL}, "without-key-id": {"skid": None}}.items():
        bad = ca("Middle", middle_key, root, **fields)
        case(f"two-middles-first-{label}", [good, bad, middle])
        case(f"two-middles-second-{label}", [good, middle, bad])
    dead = ca("Middle", middle_key, ca("Gone", other_key))
    case("two-middles-first-leads-nowhere", [good, dead, middle])
    chain = [root]
    for number, key in enumerate(keys[1:8]):
        chain.append(ca(f"Step {number}", key, chain[-1]))
        if number in (5, 6):
            case(f"middles-{number + 1}", [leaf(server, chain[-1]), *reversed(chain[1:])])

    # Where the store lies.
    label = hash_name(root)
    case("directory", [good, middle], [], dirs={f"{label}.0": root})
    case("directory-other-file-name", [good, middle], [], dirs={"root.pem": root})
    case("directory-wrong-hash", [good, middle], [], dirs={"01234567.0": root})
    case("directory-two-of-one-name", [good, middle], [], dirs={f"{label}.0": old, f"{label}.1": root})
    case("directory-number-missing", [good, middle], [], dirs={f"{label}.1": root})
    case("directory-good-file-old", [good, middle], [old], dirs={f"{label}.0": root})
    case("directory-old-file-good", [good, middle], [root], dirs={f"{label}.0": old})
    case("directory-good-file-of-others", [good, middle], [top], dirs={f"{label}.0": root})
    case("file-with-junk-before", [good, middle], ["junk", root])
    case("file-with-junk-after", [good, middle], [root, "junk"])
    case("directory-first-number-dangling", [good, middle], [], dirs={f"{label}.0": "dangling", f"{label}.1": root})
    case("directory-first-number-a-folder", [good, middle], [], dirs={f"{label}.0": "folder", f"{label}.1": root})
    case("directory-first-number-junk", [good, middle], [], dirs={f"{label}.0": "junk", f"{label}.1": root})
    case("directory-first-number-empty", [good, middle], [], dirs={f"{label}.0": "text", f"{label}.1": root})
    text, begin, last = pem(root.der), "-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----"
    case("directory-junk-after", [good, middle], [], dirs={f"{label}.0": text + JUNK})
    case("directory-trusted-certificate", [good, middle], [], dirs={f"{label}.0": (root, "/TRUSTED")})
    block = "-----BEGIN {0}-----\nAAAA\n-----END {0}-----\n".format
    for name_, content in {
        "windows-lines": text.replace("\n", "\r\n"), "old-mac-lines": text.replace("\n", "\r"),
        "spaces-after-lines": text.replace("\n", " \n"), "spaces-before-lines": text.replace("\n", "\n  "),
        "an-empty-line-inside": "\n\n".join(text.split("\n", 3)), "headers": text.replace(begin, begin + "\nA: b\n"),
        "a-zero-line": "\0\n" + text, "a-zero-in-text": "a\0b\n" + text, "two-blocks-joined": text.rstrip("\n") + pem(top.der),
        "long-lines": f"{begin}\n{base64.b64encode(root.der).decode()}\n{last}\n", "no-last-line-end": text.rstrip("\n"),
        "no-end": text.replace(last, ""), "a-byte-order-mark": "\ufeff" + text,
        "a-broken-revocation-list": text + block("X509 CRL"), "a-broken-key": block("PRIVATE KEY") + text,
        "an-unknown-block": text + block("FOO").replace("AAAA", "!!!!"), "a-byte-after-the-certificate": pem(root.der + b"\0"),
    }.items():
        case(f"file-with-{name_}", [good, middle], [content])
    # The digits of a block need their padding.
    padded = root
    while len(padded.der) % 3 == 0:
        padded = ca("Root", root_key, serial=int.from_bytes(os.urandom(5 + len(padded.der) % 7), "big") | 1)
    apart = ca("Else", other_key)
    while len(apart.der) % 3 == 0:
        apart = ca("E" + "lse" * 2, other_key, serial=int.from_bytes(os.urandom(5), "big") | 1)
    cut, bare = (pem(cert.der).replace("=", "") for cert in (padded, apart))
    case("file-with-padding", [good, middle], [padded])
    case("file-with-padding-on-its-own-line", [good, middle], [pem(padded.der).replace("=", "\n=", 1)])
    case("file-without-padding", [good, middle], [cut])
    case("file-without-padding-directory-good", [good, middle], [cut], dirs={f"{label}.0": root})
    case("file-with-no-end-directory-good", [good, middle], [text[:text.index(last)]], dirs={f"{label}.0": root})
    case("file-with-another-without-padding", [good, middle], [root, bare])
    case("directory-without-padding", [good, middle], [], dirs={f"{label}.0": cut})
    case("directory-with-another-without-padding", [good, middle], [], dirs={f"{label}.0": text + bare})
    case("directory-two-of-one-name-one-without-padding", [good, middle], [], dirs={f"{label}.0": root, f"{label}.1": cut})
    # A certificate in the file of another name.
    between, second = hash_name(middle), ca("Second", other_key, middle)
    case("directory-old-root-in-another-file", [good, middle], [], dirs={f"{between}.0": old, f"{label}.0": root})
    case("directory-old-root-in-another-file-too", [good, middle], [],
         dirs={f"{between}.0": pem(ca("Middle", other_key, root).der) + pem(old.der), f"{label}.0": root})
    case("directory-old-middle-in-another-file", [leaf(server, second), second, middle], [root],
         dirs={f"{hash_name(second)}.0": ca("Middle", middle_key, root, dates=EXPIRED)})
    case("directory-old-root-in-another-file-root-in-file", [good, middle], [root], dirs={f"{between}.0": old})
    case("directory-root-in-another-file", [good, middle], [], dirs={f"{between}.0": root})
    case("directory-old-root-in-a-file-of-no-name", [good, middle], [], dirs={"01234567.0": old, f"{label}.0": root})
    case("directory-another-in-the-same-file", [good, middle], [], dirs={f"{label}.0": pem(top.der) + text})
    case("file-old-with-a-byte-after-directory-good", [good, middle], [pem(old.der + b"\0")], dirs={f"{label}.0": root})
    case("file-with-text", [good, middle], ["text", root, "text"])
    case("file-with-trusted-certificate", [good, middle], [(root, "/TRUSTED")])
    case("file-with-x509-certificate", [good, middle], [(root, "/X509")])
    return certs, found


# --------------------------------------------------------- the question

def ask(folder, certs, host, store, dirs, sent):
    """Python's answer, as `urllib` with these certificates gets it."""
    file, chain, place = folder / "store.pem", folder / "chain.pem", Path(tempfile.mkdtemp(dir=folder))
    file.write_bytes(expand(certs, store))
    chain.write_bytes(expand(certs, sent))
    for label, parts in dirs.items():
        if parts == "folder":
            (place / label).mkdir()
        elif parts == "dangling":
            (place / label).symlink_to("nothing")
        else:
            (place / label).write_bytes(expand(certs, parts))
    os.environ.update(SSL_CERT_FILE=str(file), SSL_CERT_DIR=str(place))
    offered = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    offered.set_ciphers("DEFAULT:@SECLEVEL=0")
    offered.load_cert_chain(chain, KEY)
    listener = socket.create_server(("127.0.0.1", 0))

    def serve():
        connection, _ = listener.accept()
        try:
            with offered.wrap_socket(connection, server_side=True) as peer:
                peer.recv(1)
        except OSError:
            pass

    thread = threading.Thread(target=serve)
    thread.start()
    try:
        with socket.create_connection(listener.getsockname()) as raw:
            with ssl.create_default_context().wrap_socket(raw, server_hostname=host):
                return "trusted"
    except ssl.SSLCertVerificationError as error:
        return f"refused: {error.verify_message}"
    finally:
        thread.join()
        listener.close()


def render(certs, records):
    out = [f"cert {number} {base64.b64encode(der).decode()}" for der, number in certs.items()]
    for label, host, file, dirs, sent, answer in records:
        out += ["", f"case {label}", f"host {host}", f"python {answer}", f"file {file}"]
        out += [f"dir {name} {parts}" for name, parts in dirs.items()]
        out.append(f"server {sent}")
    return "\n".join(out) + "\n"


def parse(text):
    """The certificates by number, and the records of `cases` with Python's answer."""
    head, *blocks = text.rstrip("\n").split("\n\n")
    certs = {number: base64.b64decode(der) for _, number, der in map(str.split, head.splitlines())}
    records = []
    for block in blocks:
        lines = [line.split(" ", 1) for line in block.splitlines()]
        value = dict(lines)
        dirs = dict(rest.split(" ", 1) for word, rest in lines if word == "dir")
        records.append((value["case"], value["host"], value["file"], dirs, value["server"], value["python"]))
    return certs, records


def expand(certs, parts):
    out = {"text": TEXT, "junk": JUNK}
    for part in parts.split():
        number, _, label = part.partition("/")
        if part[0] == "=":
            out[part] = base64.b64decode(part[1:]).decode()
        elif number in certs:
            out[part] = pem(certs[number], f"{label} CERTIFICATE".strip())
    return "".join(out[part] for part in parts.split()).encode()


def main():
    if sys.argv[1:] not in (["--write"], ["--check"]):
        sys.exit(__doc__)
    if sys.version_info[:2] != (3, 14):
        sys.exit("this needs CPython 3.14")
    if ssl.OPENSSL_VERSION.split()[1] != OPENSSL:
        print(f"not checked: the table is for OpenSSL {OPENSSL}, and this is {ssl.OPENSSL_VERSION}")
        sys.exit(sys.argv[1] == "--write")
    with tempfile.TemporaryDirectory() as scratch:
        folder = Path(scratch)
        if sys.argv[1] == "--write":
            numbered, found = cases(folder)
            certs = {number: der for der, number in numbered.items()}
            OUT.write_text(render(numbered, [(*record, ask(folder, certs, *record[1:])) for record in found]))
            return
        certs, records = parse(OUT.read_text())
        wrong = [f"{label}: {answer!r} is now {now!r}" for label, *record, answer in records
                 if (now := ask(folder, certs, *record)) != answer]
    sys.exit("\n".join(wrong) or None)


if __name__ == "__main__":
    main()
