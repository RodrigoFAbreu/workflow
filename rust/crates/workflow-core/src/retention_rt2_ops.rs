//! Function probes for RT2; fixtures are shared with the Python wrappers.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Map, Value};

use crate::parity_ops::{Args, BadRequest, Frame};
use crate::pyfmt::os::{oserror_class, oserror_text};
use crate::retention_archive::{
    self as archive, ArchiveEntry, ArchiveTable, Error, Hashing, Record,
};
use crate::tar_writer::{Kind, TarWriter};

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("String writes cannot fail");
    }
    out
}

fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex"))
        .collect()
}

fn bytes(value: &Value) -> Vec<u8> {
    match value.as_str() {
        Some(text) => text.as_bytes().to_vec(),
        None => value["hex"].as_str().map_or_else(Vec::new, unhex),
    }
}

fn os(value: &Value) -> OsString {
    OsString::from_vec(bytes(value))
}

fn path(value: &Value) -> PathBuf {
    PathBuf::from(os(value))
}

fn kind(value: &Value) -> Kind {
    match value.as_str() {
        Some("file") => Kind::File,
        Some("symlink") => Kind::Symlink,
        _ => Kind::Directory,
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn byte_option(value: &Value) -> Option<Vec<u8>> {
    (!value.is_null()).then(|| bytes(value))
}

/// A probe timestamp in nanoseconds: absent is 0, and the whole range a signed or unsigned 64-bit
/// JSON integer holds is kept; anything else is refused instead of read as 0.
fn nanoseconds(value: &Value) -> i128 {
    if value.is_null() {
        return 0;
    }
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
        .unwrap_or_else(|| panic!("workflow-core: probe timestamp {value} is not a 64-bit integer"))
}

fn record(spec: &Value) -> Record {
    Record {
        path: bytes(&spec["path"]),
        kind: kind(&spec["kind"]),
        mode: spec["mode"].as_u64().unwrap_or(0) as u32,
        size: spec["size"].as_u64().unwrap_or(0),
        mtime_ns: nanoseconds(&spec["mtime_ns"]),
        ctime_ns: nanoseconds(&spec["ctime_ns"]),
        target: byte_option(&spec["target"]),
        sha256: spec["sha256"].as_str().map(str::to_owned),
    }
}

fn record_frame(records: Vec<Record>) -> Frame {
    Frame::Json(Value::Array(
        records
            .into_iter()
            .map(|record| {
                json!({
                    "path": hex(&record.path), "type": record.kind.as_str(), "mode": record.mode,
                    "size": record.size, "mtime_ns": record.mtime_ns, "ctime_ns": null,
                    "target": record.target.as_deref().map(hex), "sha256": record.sha256,
                })
            })
            .collect(),
    ))
}

fn replace_invalid(bytes: &[u8]) -> String {
    let mut result = String::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                result.push_str(text);
                break;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                result.push_str(std::str::from_utf8(&rest[..valid]).expect("valid prefix"));
                let invalid = error.error_len().unwrap_or(rest.len() - valid);
                result.extend(std::iter::repeat_n('?', invalid));
                rest = &rest[valid + invalid..];
            }
        }
    }
    result
}

fn outcome(result: Result<Frame, Error>) -> Frame {
    match result {
        Ok(frame) => frame,
        Err(Error::Refused(error)) => Frame::Json(json!({
            "class": "RetentionError", "code": error.code,
            "message": replace_invalid(&error.message), "next_step": replace_invalid(&error.next_step),
        })),
        Err(Error::Io(error)) => {
            let (class, text) = error.raw_os_error().map_or_else(
                || ("OSError", error.to_string()),
                |errno| (oserror_class(errno), oserror_text(&error, None, None)),
            );
            Frame::Exception(format!("{class}: {text}"))
        }
    }
}

fn setup(config: &Value) -> io::Result<File> {
    for directory in items(&config["dirs"]) {
        fs::create_dir_all(path(directory))?;
    }
    if config["large_fixture"] == true {
        File::create("item/large")?.set_len(1 << 20)?;
    }
    for link in items(&config["links"]) {
        symlink(path(&link[1]), path(&link[0]))?;
    }
    for link in items(&config["hard"]) {
        fs::hard_link(path(&link[1]), path(&link[0]))?;
    }
    for name in items(&config["fifos"]) {
        let status = Command::new("mkfifo").arg("--").arg(path(name)).status()?;
        if !status.success() {
            return Err(io::Error::other("mkfifo fixture failed"));
        }
    }
    for stamp in items(&config["stamp"]) {
        let status = Command::new("touch")
            .args(["-h", "-d"])
            .arg(format!("@{}", stamp[1].as_str().unwrap_or("0")))
            .arg("--")
            .arg(path(&stamp[0]))
            .status()?;
        if !status.success() {
            return Err(io::Error::other("touch fixture failed"));
        }
    }
    for spec in items(&config["mode"]) {
        fs::set_permissions(
            path(&spec[0]),
            fs::Permissions::from_mode(spec[1].as_u64().unwrap_or(0) as u32),
        )?;
    }
    File::open(".")
}

fn setting(config: &Value, key: &str, default: &str) -> OsString {
    config.get(key).map_or_else(|| OsString::from(default), os)
}

fn folder_op(op: &str, config: &Value) -> Result<Frame, Error> {
    let root = setup(config)?;
    let item = setting(config, "item", "item");
    let zstd = setting(config, "zstd", "zstd");
    let name = setting(config, "archive", "arc.zst");
    let run = || match op {
        "rt2.pack" => {
            let mut tar = TarWriter::new(Vec::new());
            let recs = archive::pack(&root, &item, &mut tar)?;
            let data = tar.finish()?;
            if config["records"] == true {
                Ok(record_frame(recs))
            } else {
                Ok(Frame::Bytes(data))
            }
        }
        "rt2.hash_folder" => archive::hash_folder(&root, &item).map(record_frame),
        "rt2.pack_to" => {
            let name = Path::new("rt2-output.zst");
            let result = (|| {
                archive::pack_to(&zstd, &File::create(name)?, &root, &item)?;
                Ok(Frame::Bytes(
                    Command::new("zstd").arg("-dc").arg(name).output()?.stdout,
                ))
            })();
            if name.exists() {
                fs::remove_file(name)?;
            }
            if config["large_fixture"] == true {
                fs::remove_file("item/large")?;
            }
            result
        }
        "rt2.verify" => {
            let records: Vec<_> = items(&config["records"]).iter().map(record).collect();
            archive::verify(&zstd, &root, &name, &item, &records).map(|()| Frame::Json(Value::Null))
        }
        "rt2.archive_table" => {
            let table = archive::archive_table(&zstd, &root, &name, &item)?;
            let mut rows: Vec<_> = table.into_iter().collect();
            rows.sort_by_cached_key(|(name, _)| crate::pyfmt::os::str_units(name));
            Ok(Frame::Json(Value::Array(
                rows.into_iter()
                    .map(|(name, entry)| {
                        json!([
                            hex(&name),
                            entry.kind.as_str(),
                            entry.size,
                            entry.target.as_deref().map(hex),
                            entry.sha256
                        ])
                    })
                    .collect(),
            )))
        }
        _ => unreachable!("only folder ops call this function"),
    };
    let result = run();
    for address in items(&config["fifos"]) {
        fs::remove_file(path(address))?;
    }
    result
}

fn header(spec: &Value) -> Frame {
    let mut spec_record = record(spec);
    if spec.get("kind").is_none() {
        spec_record.kind = Kind::File;
    }
    spec_record.target = byte_option(&spec["linkname"]);
    let name = bytes(&spec["name"]);
    let mut info = archive::tarinfo(&name, &spec_record);
    let uname = bytes(&spec["uname"]);
    let gname = bytes(&spec["gname"]);
    info.uid = spec["uid"].as_i64().unwrap_or(0);
    info.gid = spec["gid"].as_i64().unwrap_or(0);
    info.uname = &uname;
    info.gname = &gname;
    Frame::Bytes(info.header())
}

struct BadFd;

impl Read for BadFd {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(9))
    }
}

fn hashing(args: &[Value]) -> io::Result<Frame> {
    let file = File::open(path(&args[0]))?;
    let mut fd: Box<dyn Read> = if args.get(3) == Some(&Value::Bool(true)) {
        Box::new(BadFd)
    } else {
        Box::new(file)
    };
    let mut hashing = Hashing::new(&mut fd, args[1].as_u64().unwrap_or(0));
    let mut reads = Vec::new();
    for request in items(&args[2]) {
        let count = request.as_i64().filter(|n| *n >= 0).unwrap_or(1 << 20);
        let mut buf = vec![0; count as usize];
        reads.push(match hashing.read(&mut buf) {
            Ok(n) => hex(&buf[..n]),
            Err(error) => oserror_text(&error, None, None),
        });
    }
    let count = hashing.count;
    let error = hashing.error.clone();
    Ok(Frame::Json(json!([
        reads,
        count,
        hashing.hexdigest(),
        error
    ])))
}

fn compare(item: &OsStr, specifications: &Value) -> Frame {
    Frame::Json(Value::Array(
        items(specifications)
            .iter()
            .map(|spec| {
                let record = record(spec);
                let comparable = archive::comparable(&record);
                let mut values = vec![json!(hex(comparable.path)), json!(comparable.kind.as_str())];
                values.extend(comparable.size.map(|size| json!(size)));
                values.push(json!(comparable.mtime_ns));
                values.push(json!(comparable.ctime_ns));
                json!([
                    hex(&archive::expected_name(item.as_bytes(), &record.path)),
                    values
                ])
            })
            .collect(),
    ))
}

fn differences(args: &[Value]) -> Frame {
    let table: ArchiveTable = items(&args[0])
        .iter()
        .map(|entry| {
            (
                bytes(&entry[0]),
                ArchiveEntry {
                    kind: kind(&entry[1]),
                    size: entry[2].as_u64().unwrap_or(0),
                    target: byte_option(&entry[3]),
                    sha256: entry[4].as_str().map(str::to_owned),
                },
            )
        })
        .collect();
    let records: Vec<_> = items(&args[1]).iter().map(record).collect();
    let (diffs, missing) = archive::differences(&table, &records, args[2] == true);
    if let Some(name) = args.get(3).filter(|v| !v.is_null()) {
        let name = os(name);
        let error = archive::mismatch(&diffs, missing, &name);
        if args.get(4) == Some(&Value::Bool(true)) {
            if let Error::Refused(error) = error {
                return Frame::Bytes(error.next_step);
            }
            unreachable!();
        }
        return outcome(Err(error));
    }
    let diffs: Vec<_> = diffs
        .iter()
        .map(|(path, detail)| [hex(path), (*detail).to_owned()])
        .collect();
    Frame::Json(json!([diffs, missing]))
}

pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let input = Args { op, args, kwargs };
    let value = input.raw(0, "input")?;
    let frame = match op {
        "rt2.header" => header(value),
        "rt2.hashing" => outcome(hashing(args).map_err(Error::Io)),
        "rt2.pack" | "rt2.hash_folder" | "rt2.pack_to" | "rt2.verify" | "rt2.archive_table" => {
            match folder_op(op, value) {
                Err(Error::Refused(error)) if value["raw_next_step"] == true => {
                    Frame::Bytes(error.next_step)
                }
                Err(Error::Refused(error)) if value["raw_refusal"] == true => {
                    Frame::Bytes(error.message)
                }
                result => outcome(result),
            }
        }
        "rt2.comparable" => compare(&os(value), input.raw(1, "specs")?),
        "rt2.differences" => differences(args),
        "rt2.stderr" => {
            let octets = value.as_str().map(unhex);
            let broken = args.get(2) == Some(&Value::Bool(true));
            Frame::Str(archive::stderr_text(octets.as_deref().filter(|_| !broken)))
        }
        _ => return Ok(None),
    };
    Ok(Some(frame))
}
