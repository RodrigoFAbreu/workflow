# Makes gzip files, whole and damaged, from a seeded generator.
import base64, gzip, hashlib, io, random, struct, tarfile, zlib

def sha(data):
    return hashlib.sha256(data).hexdigest()

def member(random, data, damage=True):
    """One gzip member; now and then with optional header fields, or a wrong trailer."""
    level, strategy = random.randint(0, 9), random.choice([0, 0, 0, 1, 2, 3, 4])
    packer = zlib.compressobj(level, zlib.DEFLATED, -15, random.randint(1, 9), strategy)
    body = b""
    for start in range(0, len(data) or 1, step := random.choice([1 << 30, 70000, 5000])):
        body += packer.compress(data[start:start + step])
        if random.random() < .3:
            body += packer.flush(random.choice([zlib.Z_SYNC_FLUSH, zlib.Z_FULL_FLUSH, zlib.Z_PARTIAL_FLUSH]))
    body += packer.flush()
    flags = random.choice([0, 0, 0, 2, 4, 8, 16, 31])
    header = b"\x1f\x8b\x08" + bytes([flags]) + b"\0\0\0\0\2\xff"
    header += (b"\3\0abc" if flags & 4 else b"") + (b"name\0" if flags & 8 else b"")
    header += (b"note\0" if flags & 16 else b"") + (b"hc" if flags & 2 else b"")
    crc, size = zlib.crc32(data), len(data)
    if damage and random.random() < .1:
        crc, size = random.choice([(crc ^ 1, size), (crc, size + 1), (0, size)])
    return header + body + struct.pack("<II", crc, size)

def mutate(random, data, most=3):
    data = bytearray(data)
    for _ in range(random.randint(1, most)):
        at = random.randrange(len(data) + 1)
        what = random.randrange(7)
        if what == 0:
            del data[at:]
        elif what == 1:
            del data[at:at + random.choice([1, 2, 512])]
        elif what == 2:
            data[at:at] = random.choice([b"\0", b"\xff", bytes(512), random.randbytes(3)])
        elif at < len(data):
            data[at] = random.choice([data[at] ^ 1 << random.randrange(8), random.randrange(256), 0, 32, 255])
    return bytes(data)
