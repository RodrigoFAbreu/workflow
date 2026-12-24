//! `tar` against CPython 3.14. Python makes the files, from fixed seeds, and
//! says what it reads from them; damaged ones must fail at the same place with the same words.

use std::fs::{self, File};

use serde_json::{json, Value};

use crate::package::mkdtemp;
use crate::release::sha256;
use crate::tar::{TarFault, TarFile};

#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

/// `CASES` holds seeds. `answer(random)` returns the file and what Python reads from it.
const COMMON: &str = include_str!("../../workflow-pyvalue/tests/python/gzip_files.py");

fn compare(script: &str, seeds: usize, answer: impl Fn(File, &Value) -> Value) {
    if !python::available() {
        return;
    }
    let run = "for seed in CASES:\n    file, asked, found = answer(random.Random(seed))\n    \
               out.append([base64.b64encode(file).decode(), asked, found])\n";
    let cases: Vec<_> = (0..seeds).map(|seed| json!(seed)).collect();
    let answers = python::answers(&format!("{COMMON}{script}\n{run}"), &cases);
    let dir = mkdtemp(b"wm-archive-", &std::env::temp_dir()).unwrap();
    let path = dir.join("file");
    let mut differences = Vec::new();
    for (seed, expected) in answers.iter().enumerate() {
        fs::write(&path, unbase64(expected[0].as_str().unwrap())).unwrap();
        let found = answer(File::open(&path).unwrap(), &expected[1]);
        if found != expected[2] {
            let python = &expected[2];
            differences.push(format!("seed {seed}\n  python {python}\n  rust   {found}"));
        }
    }
    fs::remove_dir_all(&dir).unwrap();
    python::report(answers.len(), &differences);
}

fn unbase64(text: &str) -> Vec<u8> {
    workflow_core::pyfmt::conv::py_b64decode(&json!(text)).unwrap()
}

/// Members with every kind of header, damaged below the compression and in it, read as
/// `_extract_into` reads them.
const ARCHIVES: &str = r#"
NAMES = ["w/a", "w/dir/", "w", "w/" + "n" * 99, "w/" + "d" * 80 + "/" + "f" * 90, "w/caf\u00e9", "w/\udcff", "./w", "w//a/", "/"]
NUMBERS = [b"0", b"5", b"512", b"1000", b"-1", b"-512", b"x", b"", b" 7 ", b"1_0", b"9" * 25, b"9" * 5000, "\u0663".encode(), b"\xff"]
FIELDS = [b"0000644\0", b"644 \0\0\0\0", b"        ", b"-000001\0", b"0o644\0\0\0", b"\x80\0\0\0\0\0\1\xa4", b"\xff" * 8, b"6_44\0\0\0\0", b"8\0\0\0\0\0\0\0", b"\xe9\0\0\0\0\0\0\0"]

def header(random, name, kind, size, **fields):
    info = tarfile.TarInfo(name)
    info.type, info.size, info.mode = kind, size, random.choice([0o644, 0o755])
    block = bytearray(info.tobuf(random.choice([tarfile.GNU_FORMAT, tarfile.PAX_FORMAT]))[-512:])
    for start, field in fields.get("put", {}).items():
        block[start:start + len(field)] = field
    if random.random() < .1:
        block[100:108] = random.choice(FIELDS)
    if random.random() < .05:
        block[124:136] = random.choice([b"\x80" + bytes(9) + b"\2\0", b"\x80" + b"\xff" * 11, b"\xff" * 12, b"\0" * 12])
    if random.random() < .97:
        block[148:156] = b"%06o\0 " % (256 + sum(block[:148]) + sum(block[156:]))
    return bytes(block)

def padded(data):
    return data + bytes(-len(data) % 512)

def record(key, value, wrong=0):
    size = len(key) + len(value) + 3
    size += len(str(size + len(str(size))))
    return b"%d %s=%s\n" % (size + wrong, key, value)

def pax(random):
    keys = [b"path", b"path", b"size", b"mtime", b"linkpath", b"comment", b"hdrcharset", b"uid"]
    if random.random() < .4:
        keys = [b"GNU.sparse." + key for key in (b"map", b"size", b"realsize", b"name", b"offset", b"numbytes", b"major", b"minor")]
        if random.random() < .3:
            return record(b"GNU.sparse.major", b"1") + record(b"GNU.sparse.minor", b"0") + record(b"GNU.sparse.realsize", b"%d" % random.choice([5, 700, 2000]))
    out = b""
    for _ in range(random.randint(1, 4)):
        key = random.choice(keys)
        value = random.choice(NUMBERS)
        if key.endswith(b"map"):
            value = b",".join(b"%d" % random.choice([0, 0, 5, 100, 600, 1000, -3]) for _ in range(random.choice([2, 4, 5, 6]))) + random.choice([b"", b"", b"", b",x"])
        elif key in (b"path", b"GNU.sparse.name"):
            value = random.choice(NAMES).encode("utf-8", "surrogateescape")
        out += record(key, value, random.choice([0] * 20 + [1, -1, -9]))
    return out

def entries(random):
    out = b""
    for _ in range(random.randint(1, 5)):
        for _ in range(random.choice([0, 0, 0, 1, 1, 2])):
            kind = random.choice([b"L", b"K", b"x", b"x", b"x", b"g", b"X"])
            data = random.choice(NAMES).encode("utf-8", "surrogateescape") + b"\0" if kind in b"LK" else pax(random)
            out += header(random, "ext", kind, len(data)) + padded(data)
        data = random.randbytes(random.choice([0, 5, 512, 1000, 3000]))
        if random.random() < .2:
            data = random.choice([b"1\n0\n5\n", b"2\n0\n3\n600\n4\n", b"x\n", b"9\n1\n"]) .ljust(512, b"\0") + data
        kind = random.choice([b"0"] * 8 + [b"\0", b"\0", b"5", b"5", b"1", b"2", b"3", b"6", b"7", b"S", b"9", b"V"])
        put = {}
        if random.random() < .2:
            put[345] = random.choice([b"prefix", b"a/b/", b"\xff"])
        if kind == b"S":
            put[386] = random.choice([b"%011o\0%011o\0" % (0, 5), b"junk", b""])
            put[482] = random.choice([b"\0", b"\1"])
            put[483] = b"%011o\0" % len(data)
        out += header(random, random.choice(NAMES[:4] + NAMES[7:9]), kind, len(data), put=put)
        out += (bytes(512) if put.get(482) == b"\1" else b"") + padded(data)
        if random.random() < .03:
            out += bytes(512)
    return out + bytes(random.choice([0, 512, 1024, 10240]))

def answer(random):
    inner = entries(random)
    if random.random() < .5:
        inner = mutate(random, inner, 2)
    file = member(random, inner, damage=False)
    if random.random() < .25:
        file = mutate(random, file, 2)
    found, total = [], 0
    try:
        with tarfile.open(fileobj=io.BytesIO(file), mode="r:gz") as tar:
            for info in tar:
                size = info.size if abs(info.size) < 10 ** 30 else 0
                found.append([info.name.encode("utf-8", "surrogateescape").hex(), info.type[0], str(info.mode), str(size)])
                total += info.size
                if info.type not in (b"0", b"\0") or total > 1 << 28:
                    continue
                data = tar.extractfile(info).read()
                found.append([len(data), sha(data)])
    except (tarfile.TarError, EOFError, zlib.error, OSError) as exc:
        found.append(str(exc))
    except (ValueError, IndexError) as exc:
        found.append(type(exc).__name__ + ": " + str(exc))
    return file, None, found
"#;

fn listed(file: File, found: &mut Vec<Value>) -> Result<(), TarFault> {
    let mut tar = TarFile::over(file)?;
    let mut total = 0i128;
    while let Some(member) = tar.next()? {
        let name: String = member.name.iter().map(|b| format!("{b:02x}")).collect();
        let size = member.size;
        let shown = if size.unsigned_abs() < 10u128.pow(30) {
            size
        } else {
            0
        };
        let (mode, shown) = (member.mode.to_string(), shown.to_string());
        found.push(json!([name, member.kind, mode, shown]));
        total = total.saturating_add(size);
        if matches!(member.kind, b'0' | 0) && total <= 1 << 28 {
            let data = tar.contents(&member)?;
            found.push(json!([data.len(), sha256(&data)]));
        }
    }
    Ok(())
}

#[test]
fn an_archive_reads_as_in_python() {
    compare(ARCHIVES, 1500, |file, _| {
        let mut found = Vec::new();
        match listed(file, &mut found) {
            Ok(()) => {}
            Err(TarFault::Unreadable(text) | TarFault::Os(text)) => found.push(json!(text)),
            Err(TarFault::Python(error)) => found.push(json!(error.frame_text())),
        }
        Value::Array(found)
    });
}
