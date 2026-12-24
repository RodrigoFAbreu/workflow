//! `pyfmt::gzip`, and `tarfile` over it, against CPython 3.14. Python makes the files, from fixed
//! seeds, and says what it reads from them; damaged ones must fail in the same call with the same
//! words.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use workflow_core::pyfmt::conv::py_b64decode;
use workflow_core::pyfmt::gzip::GzipFile;
use workflow_core::pyfmt::tarfile::extract_data;

#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

const COMMON: &str = include_str!("../../workflow-pyvalue/tests/python/gzip_files.py");

/// `answer(random)` of `script` returns a file, what to ask of it, and what Python answers.
fn compare(script: &str, seeds: usize, answer: impl Fn(&[u8], &Value) -> Value) {
    if !python::available() {
        return;
    }
    let run = "for seed in CASES:\n    file, asked, found = answer(random.Random(seed))\n    \
               out.append([base64.b64encode(file).decode(), asked, found])\n";
    let cases: Vec<_> = (0..seeds).map(|seed| json!(seed)).collect();
    let answers = python::answers(&format!("{COMMON}{script}\n{run}"), &cases);
    let mut differences = Vec::new();
    for (seed, expected) in answers.iter().enumerate() {
        let found = answer(&py_b64decode(&expected[0]).unwrap(), &expected[1]);
        if found != expected[2] {
            let python = &expected[2];
            differences.push(format!("seed {seed}\n  python {python}\n  rust   {found}"));
        }
    }
    python::report(answers.len(), &differences);
}

fn sha(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read(file: &[u8], asked: &Value) -> Value {
    let mut file = GzipFile::new(Cursor::new(file));
    let mut found = Vec::new();
    for step in asked.as_array().unwrap() {
        let number = step[1].as_u64().unwrap();
        let result = if step[0] == json!(true) {
            file.seek(number as i64).map(|()| json!(file.tell()))
        } else {
            let data = file.read(number as usize);
            data.map(|data| json!([data.len(), sha(&data), file.tell()]))
        };
        match result {
            Ok(value) => found.push(value),
            Err(error) => {
                found.push(json!([error.class(), error.message()]));
                break;
            }
        }
    }
    Value::Array(found)
}

/// What each read of a sequence gives, and the failure that ends it.
const READS: &str = r#"
def reads(random, file, steps):
    asked, found = [], []
    opened = gzip.GzipFile(fileobj=io.BytesIO(file))
    for seek, number in steps:
        asked.append([seek, number])
        try:
            if seek:
                opened.seek(number)
                found.append(opened.tell())
            else:
                data = opened.read(number)
                found.append([len(data), sha(data), opened.tell()])
        except (zlib.error, EOFError, OSError) as exc:
            found.append([type(exc).__name__, str(exc)])
            break
    return file, asked, found
"#;

/// Zeros up to the limit of a read, which the end of the stream or a damaged place follows.
const LIMITS: &str = r#"
def answer(random):
    size = random.choice([131072, 262144, 393216])
    file = gzip.compress(bytes(size), mtime=0)
    if random.random() < .7:
        file = bytearray(file)
        file[-random.randint(1, 14)] ^= 1 << random.randrange(8)
        file = bytes(file[:len(file) - random.choice([0, 0, random.randint(1, 14)])])
    number = random.choice([512, 65536, 131072, 262144, 393216, 1 << 20])
    return reads(random, file, [[False, number]] * (size // number + 3))
"#;

#[test]
fn the_end_of_a_stream_belongs_to_the_read_that_reaches_it() {
    compare(&format!("{READS}{LIMITS}"), 100, read);
}

const SEQUENCES: &str = r#"
def answer(random):
    kinds = [lambda n: random.randbytes(n), lambda n: bytes(n), lambda n: bytes(random.choices(b"abcd", k=n)),
             lambda n: (random.randbytes(300) * (n // 300 + 1))[:n],
             lambda n: (b"The quick brown fox %d\n" % random.randrange(99) * (n // 20 + 1))[:n]]
    sizes = [0, 1, 700, 40000, 131071, 131072, 131073, 262144, 300000]
    file = b"".join(member(random, random.choice(kinds)(random.choice(sizes))) + bytes(random.choice([0, 0, 3]))
                    for _ in range(random.choice([1, 1, 1, 2, 3])))
    if random.random() < .6:
        file = mutate(random, file)
    numbers = [1, 512, 1024, 100000, 131072, 131073, 270000, 1 << 20]
    return reads(random, file, [[random.random() < .2, random.choice(numbers)] for _ in range(40)])
"#;

#[test]
fn a_gzip_file_reads_as_in_python() {
    compare(&format!("{READS}{SEQUENCES}"), 150, read);
}

/// Short streams, damaged, cut or of random bits, which reach every refusal of zlib.
const SHORT: &str = r#"
def answer(random):
    data = random.choice([random.randbytes, bytes, lambda n: bytes(random.choices(b"abcdefgh", k=n))])(random.randrange(700))
    file = member(random, data)
    if random.random() < .4:
        first = random.choice([0, 1, 2, 3, 4, 5, 5, 5, 5, 7])
        body = bytes([random.randrange(32) << 3 | first]) + random.randbytes(random.randrange(200))
        file = b"\x1f\x8b\x08" + bytes(7) + body
    elif random.random() < .9:
        file = mutate(random, file)
    return reads(random, file, [[False, random.choice([1, 100, 1024])] for _ in range(20)])
"#;

#[test]
fn a_short_damaged_stream_reads_as_in_python() {
    compare(&format!("{READS}{SHORT}"), 3000, read);
}

/// Bundle archives, some of whose tars end at the limit of a read, with and without the blocks
/// that end a tar, and what `extractall` leaves of them.
const BUNDLES: &str = r#"
import os, tempfile

def answer(random):
    inner = io.BytesIO()
    with tarfile.open(fileobj=inner, mode="w", format=random.choice([tarfile.GNU_FORMAT, tarfile.PAX_FORMAT])) as tar:
        folder = tarfile.TarInfo("current")
        folder.type, folder.mode = tarfile.DIRTYPE, 0o755
        tar.addfile(folder)
        def add(name, size):
            info = tarfile.TarInfo("current/" + name)
            info.size = size
            tar.addfile(info, io.BytesIO(random.choice([bytes, random.randbytes])(size)))
        for number in range(random.randint(0, 4)):
            add(random.choice(["%d.md", "%d" + "n" * 120]) % number, random.choice([0, 5, 512, 3000, 20000, 90000, 200000]))
        if random.random() < .7:
            left = random.choice([131072, 655360, 1310720]) - tar.offset - 512
            add("last", max(0, left - random.choice([0, 0, 0, 1, 512, 1024])))
        end = tar.offset
    inner = inner.getvalue()
    if random.random() < .4:
        inner = inner[:end]
    elif random.random() < .3:
        inner = inner[:end] + bytes(1024)
    file = member(random, inner)
    what = random.random()
    if what < .4:
        file = mutate(random, file)
    elif what < .7:
        file = file[:-14] + mutate(random, file[-14:])
    with tempfile.TemporaryDirectory() as folder:
        path, out, found = folder + "/file", folder + "/out", []
        os.mkdir(out)
        with open(path, "wb") as opened:
            opened.write(file)
        try:
            with tarfile.open(path) as tar:
                tar.extractall(out, filter="data")
        except Exception as exc:
            found.append([type(exc).__name__, str(exc).replace(folder, "TMP")])
        for parent, _, names in os.walk(out):
            for name in names:
                with open(parent + "/" + name, "rb") as opened:
                    data = opened.read()
                found.append([os.fsencode(os.path.relpath(parent + "/" + name, out)).hex(), len(data), sha(data)])
        found.sort()
    return file, None, found
"#;

fn list(folder: &Path, root: &Path, found: &mut Vec<Value>) {
    use std::os::unix::ffi::OsStrExt;
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            list(&path, root, found);
            continue;
        }
        let name = path.strip_prefix(root).unwrap().as_os_str().as_bytes();
        let name: String = name.iter().map(|byte| format!("{byte:02x}")).collect();
        let data = fs::read(&path).unwrap();
        found.push(json!([name, data.len(), sha(&data)]));
    }
}

#[test]
fn a_bundle_archive_extracts_as_in_python() {
    let folder = std::env::temp_dir().join(format!("wc-gzip-bundles-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let out = folder.join("out");
    compare(BUNDLES, 150, |file, _| {
        fs::create_dir_all(&out).unwrap();
        fs::write(folder.join("file"), file).unwrap();
        let mut found = Vec::new();
        if let Err(error) = extract_data(&folder.join("file"), &out) {
            let text = error.message().replace(folder.to_str().unwrap(), "TMP");
            found.push(json!([error.class(), text]));
        }
        list(&out, &out, &mut found);
        found.sort_by_key(|entry| entry[0].as_str().unwrap().to_owned());
        fs::remove_dir_all(&folder).unwrap();
        Value::Array(found)
    });
}
