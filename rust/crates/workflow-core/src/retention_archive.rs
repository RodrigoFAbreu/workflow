//! Streaming pack and comparison for the retention engine.

mod process;
mod walk;
pub(crate) use walk::{kind_of, record, scan, tarinfo};
#[cfg(test)]
pub(crate) use walk::{ReadlinkHook, AFTER_READLINK};

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;

use sha2::{Digest, Sha256};

use crate::pyfmt::os::{oserror_text, str_units, strerror};
use crate::pyfmt::py_repr_code_points;
use crate::pyfmt::tarfile::{StreamArchive, StreamMember};
use crate::tar_writer::{Kind, TarWriter};
pub(crate) use process::stderr_text;
use process::SystemZstd;
use walk::{open_at, walk, OpenKind};

const CHUNK: usize = 1 << 20;
const RETRY_FOLDER: &str = "run it again when nothing writes to the review folder";
const CHECK_ZSTD: &str = "check free space and the zstd program";

#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: Vec<u8>,
    pub next_step: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    Refused(Refusal),
    Io(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(error) => out.write_str(&String::from_utf8_lossy(&error.message)),
            Self::Io(error) => out.write_str(&io_text(error)),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn refuse(code: &'static str, message: impl Into<String>, next_step: impl Into<String>) -> Error {
    Error::Refused(Refusal {
        code,
        message: decode_shown(&message.into()),
        next_step: next_step.into().into_bytes(),
    })
}

fn escaped_text(text: &str) -> String {
    text.replace(ESC, &format!("{ESC}{ESC}"))
}

fn io_text(error: &io::Error) -> String {
    if error.raw_os_error().is_some() {
        escaped_text(&oserror_text(error, None, None))
    } else {
        escaped_text(&error.to_string())
    }
}

fn named_io(error: &io::Error, name: &OsStr) -> String {
    format!(
        "{}: {}",
        io_text(error),
        escaped_text(&py_repr_code_points(&str_units(name.as_bytes())))
    )
}

fn why(error: &io::Error) -> String {
    error.raw_os_error().map_or_else(
        || escaped_text(&error.to_string()),
        |code| escaped_text(&strerror(code)),
    )
}

// Reserve a pair of private-use code points while formatting paths. Escaping the
// introducer preserves actual occurrences of those code points in UTF-8 names.
const ESC: char = '\u{f0000}';

fn shown(bytes: &[u8]) -> String {
    let mut out = String::new();
    for unit in str_units(bytes) {
        if (0xdc80..=0xdcff).contains(&unit) {
            out.push(ESC);
            out.push(char::from_u32(0xf0100 + unit - 0xdc00).unwrap());
        } else if let Some(ch) = char::from_u32(unit) {
            out.push(ch);
            if ch == ESC {
                out.push(ESC);
            }
        }
    }
    out
}

fn decode_shown(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == ESC {
            if let Some(next) = chars.next() {
                let value = next as u32;
                if (0xf0180..=0xf01ff).contains(&value) {
                    out.push((value - 0xf0100) as u8);
                    continue;
                }
                if next != ESC {
                    out.extend_from_slice(ESC.encode_utf8(&mut [0; 4]).as_bytes());
                }
                out.extend_from_slice(next.encode_utf8(&mut [0; 4]).as_bytes());
                continue;
            }
        }
        out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub path: Vec<u8>,
    pub kind: Kind,
    pub mode: u32,
    pub size: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
    pub target: Option<Vec<u8>>,
    pub sha256: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comparable<'a> {
    pub path: &'a [u8],
    pub kind: Kind,
    pub size: Option<u64>,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
}

pub fn comparable(record: &Record) -> Comparable<'_> {
    Comparable {
        path: &record.path,
        kind: record.kind,
        size: (record.kind != Kind::Directory).then_some(record.size),
        mtime_ns: record.mtime_ns,
        ctime_ns: record.ctime_ns,
    }
}

pub fn expected_name(item: &[u8], path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        item.to_vec()
    } else {
        [item, b"/", path].concat()
    }
}

pub struct Hashing<R> {
    reader: R,
    size: u64,
    pub count: u64,
    digest: Sha256,
    pub error: Option<String>,
}

impl<R: Read> Hashing<R> {
    pub fn new(reader: R, size: u64) -> Self {
        Self {
            reader,
            size,
            count: 0,
            digest: Sha256::new(),
            error: None,
        }
    }

    pub fn hexdigest(self) -> String {
        format!("{:x}", self.digest.finalize())
    }
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = (buf.len() as u64).min(self.size - self.count) as usize;
        if len == 0 {
            return Ok(0);
        }
        let count = self.reader.read(&mut buf[..len]).inspect_err(|error| {
            self.error = Some(why(error));
        })?;
        self.count += count as u64;
        self.digest.update(&buf[..count]);
        Ok(count)
    }
}

pub fn pack<W: Write>(
    root: &File,
    item: &OsStr,
    tar: &mut TarWriter<W>,
) -> Result<Vec<Record>, Error> {
    walk(root, item, Some(tar))
}

pub fn hash_folder(root: &File, item: &OsStr) -> Result<Vec<Record>, Error> {
    walk::<io::Sink>(root, item, None)
}

pub fn pack_to(
    zstd: &OsStr,
    output: &File,
    root: &File,
    item: &OsStr,
) -> Result<Vec<Record>, Error> {
    let mut process = output
        .try_clone()
        .and_then(|output| SystemZstd::compress(zstd, output))
        .map_err(|error| {
            refuse(
                "pack_failed",
                format!("zstd could not start: {}", named_io(&error, zstd)),
                "check the zstd program",
            )
        })?;
    let mut tar = TarWriter::new(process.stdin());
    let result = match pack(root, item, &mut tar) {
        Ok(records) => tar.finish().map(|_| records).map_err(Error::Io),
        Err(error) => tar.abort().map_err(Error::Io).and(Err(error)),
    };
    match result {
        Err(Error::Io(error)) => {
            process.kill()?;
            process.wait()?;
            Err(refuse(
                "pack_failed",
                format!(
                    "packing failed: {}; {}",
                    io_text(&error),
                    escaped_text(&process.stderr())
                ),
                CHECK_ZSTD,
            ))
        }
        Err(other) => Err(other),
        Ok(records) => {
            let code = process.wait()?;
            if code != 0 {
                return Err(refuse(
                    "pack_failed",
                    format!("zstd exited {code}: {}", escaped_text(&process.stderr())),
                    CHECK_ZSTD,
                ));
            }
            Ok(records)
        }
    }
}

fn with_decompressed<T>(
    zstd: &OsStr,
    directory: &File,
    name: &OsStr,
    bad: impl Fn(&str) -> Error,
    open_message: impl FnOnce(&io::Error) -> String,
    read_prefix: &str,
    read_archive: impl FnOnce(&mut StreamArchive<'_>, &dyn Fn(&str) -> Error) -> Result<T, Error>,
) -> Result<T, Error> {
    let original =
        open_at(directory, name, OpenKind::Archive).map_err(|error| bad(&open_message(&error)))?;
    let mut process = SystemZstd::decompress(zstd, original)
        .map_err(|error| bad(&format!("zstd could not start: {}", named_io(&error, zstd))))?;
    let map_read = |message: &str| bad(&format!("{read_prefix}{}", escaped_text(message)));
    let mut pipe = process.stdout();
    let mut archive = StreamArchive::new(&mut pipe).map_err(|err| map_read(err.message()))?;
    let result = read_archive(&mut archive, &map_read)?;
    drop(archive);
    io::copy(&mut pipe, &mut io::sink())
        .map_err(|err| bad(&format!("{read_prefix}{}", io_text(&err))))?;
    let code = process.wait()?;
    if code != 0 {
        return Err(bad(&format!(
            "zstd exited {code}: {}",
            escaped_text(&process.stderr())
        )));
    }
    Ok(result)
}

fn next_member(
    archive: &mut StreamArchive<'_>,
    bad: &dyn Fn(&str) -> Error,
) -> Result<Option<StreamMember>, Error> {
    archive.next_member().map_err(|err| bad(err.message()))
}

fn hash_member(
    archive: &mut StreamArchive<'_>,
    member: &StreamMember,
    bad: &dyn Fn(&str) -> Error,
) -> Result<(u64, String), Error> {
    let mut source = archive.contents(member);
    let mut digest = Sha256::new();
    let mut out = DigestWriter(&mut digest);
    let count = io::copy(&mut source, &mut out).map_err(|err| {
        let text = if err.raw_os_error().is_some() {
            oserror_text(&err, None, None)
        } else {
            err.to_string()
        };
        bad(&text)
    })?;
    if i128::from(count) != member.size() {
        return Err(bad("unexpected end of data"));
    }
    Ok((count, format!("{:x}", digest.finalize())))
}

struct DigestWriter<'a>(&'a mut Sha256);

impl Write for DigestWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn verify(
    zstd: &OsStr,
    directory: &File,
    name: &OsStr,
    item: &OsStr,
    records: &[Record],
) -> Result<(), Error> {
    let bad = |detail: &str| {
        refuse(
            "verify_failed",
            format!("the archive does not match the folder: {detail}"),
            "nothing was placed; check the zstd program and the free space, then run it again",
        )
    };
    with_decompressed(
        zstd,
        directory,
        name,
        bad,
        |error| {
            format!(
                "the temporary cannot be read back: {}",
                named_io(error, name)
            )
        },
        "the archive cannot be read: ",
        |archive, read_error| {
            for record in records {
                let expected = expected_name(item.as_bytes(), &record.path);
                let member = next_member(archive, read_error)?
                    .ok_or_else(|| bad(&format!("{} is missing", shown(&expected))))?;
                if member.name() != expected {
                    return Err(bad(&format!(
                        "found {}, expected {}",
                        shown(member.name()),
                        shown(&expected)
                    )));
                }
                let ok = match record.kind {
                    Kind::Directory => member.is_dir(),
                    Kind::Symlink => {
                        member.is_sym() && Some(member.linkname()) == record.target.as_deref()
                    }
                    Kind::File => member.is_reg() && member.size() == i128::from(record.size),
                };
                if !ok {
                    return Err(bad(&format!(
                        "{} differs in type, size or target",
                        shown(member.name())
                    )));
                }
                if record.kind == Kind::File {
                    let (count, digest) = hash_member(archive, &member, read_error)?;
                    if count != record.size || Some(digest) != record.sha256 {
                        return Err(bad(&format!("{} differs in content", shown(member.name()))));
                    }
                }
            }
            if let Some(extra) = next_member(archive, read_error)? {
                return Err(bad(&format!(
                    "{} is not in the folder",
                    shown(extra.name())
                )));
            }
            Ok(())
        },
    )
}

#[derive(Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub kind: Kind,
    pub size: u64,
    pub target: Option<Vec<u8>>,
    pub sha256: Option<String>,
}

pub type ArchiveTable = BTreeMap<Vec<u8>, ArchiveEntry>;

pub fn bad_archive(name: &OsStr, why: &str, item: &OsStr) -> Error {
    bad_archive_encoded(name, &escaped_text(why), item)
}

fn bad_archive_encoded(name: &OsStr, why: &str, item: &OsStr) -> Error {
    let mut error = refuse(
        "unreadable",
        format!(
            "the archive {} cannot be read: {why}",
            shown(name.as_bytes())
        ),
        "",
    );
    if let Error::Refused(ref mut refusal) = error {
        refusal.next_step = decode_shown(&format!(
            "repair the archive or its access, then run `remove {} --apply` again",
            shown(item.as_bytes())
        ));
    }
    error
}

pub fn archive_table(
    zstd: &OsStr,
    directory: &File,
    name: &OsStr,
    item: &OsStr,
) -> Result<ArchiveTable, Error> {
    let bad = |detail: &str| bad_archive_encoded(name, detail, item);
    let prefix = [item.as_bytes(), b"/"].concat();
    with_decompressed(
        zstd,
        directory,
        name,
        bad,
        why,
        "",
        |archive, read_error| {
            let mut table = ArchiveTable::new();
            while let Some(member) = next_member(archive, read_error)? {
                let rel = if member.name() == item.as_bytes() {
                    &[][..]
                } else {
                    member
                        .name()
                        .strip_prefix(prefix.as_slice())
                        .ok_or_else(|| {
                            bad(&format!(
                                "{} is outside {}",
                                shown(member.name()),
                                shown(item.as_bytes())
                            ))
                        })?
                };
                if table.contains_key(rel) {
                    return Err(bad(&format!("{} is listed twice", shown(member.name()))));
                }
                let entry = if member.is_dir() {
                    ArchiveEntry {
                        kind: Kind::Directory,
                        size: 0,
                        target: None,
                        sha256: None,
                    }
                } else if member.is_sym() {
                    ArchiveEntry {
                        kind: Kind::Symlink,
                        size: member.linkname().len() as u64,
                        target: Some(member.linkname().to_vec()),
                        sha256: None,
                    }
                } else if member.is_reg() {
                    let (size, digest) = hash_member(archive, &member, read_error)?;
                    ArchiveEntry {
                        kind: Kind::File,
                        size,
                        target: None,
                        sha256: Some(digest),
                    }
                } else {
                    return Err(bad(&format!(
                        "{} is not a file, directory or symlink",
                        shown(member.name())
                    )));
                };
                table.insert(rel.to_vec(), entry);
            }
            Ok(table)
        },
    )
}

pub type Difference = (Vec<u8>, &'static str);

pub fn differences(
    table: &ArchiveTable,
    records: &[Record],
    allow_missing: bool,
) -> (Vec<Difference>, usize) {
    let mut diffs = Vec::new();
    let mut seen = BTreeSet::new();
    for record in records {
        seen.insert(record.path.as_slice());
        let Some(entry) = table.get(&record.path) else {
            diffs.push((record.path.clone(), "not in archive"));
            continue;
        };
        if record.kind != entry.kind
            || record.target != entry.target
            || (entry.kind == Kind::File
                && (record.size != entry.size || record.sha256 != entry.sha256))
        {
            diffs.push((record.path.clone(), "differs"));
        }
    }
    let mut missing = 0;
    for path in table.keys().filter(|path| !seen.contains(path.as_slice())) {
        if allow_missing {
            missing += 1;
        } else {
            diffs.push((path.clone(), "missing from folder"));
        }
    }
    diffs.sort_by_cached_key(|(path, why)| (str_units(path), *why));
    (diffs, missing)
}

pub fn incomplete_note(missing: usize, archive: &OsStr) -> Vec<u8> {
    let archive = shown(archive.as_bytes());
    decode_shown(&format!("{missing} archived entries are missing because an earlier run already deleted them; they are in {archive}; extract them with `zstd -dc {archive} | tar -x -C <scratch>` and merge by hand"))
}

pub fn mismatch(diffs: &[Difference], missing: usize, archive: &OsStr) -> Error {
    let shown = diffs
        .iter()
        .take(10)
        .map(|(path, why)| {
            let path = if path.is_empty() {
                ".".to_owned()
            } else {
                shown(path)
            };
            format!("{path} ({why})")
        })
        .collect::<Vec<_>>()
        .join("; ");
    let more = if diffs.len() > 10 {
        format!(" (the first 10 of {})", diffs.len())
    } else {
        String::new()
    };
    let mut step = b"the differing entries exist only in this folder, keep them (copy them out first); a later `remove` stays refused while they differ".to_vec();
    if missing != 0 {
        step.extend_from_slice(b"; ");
        step.extend_from_slice(&incomplete_note(missing, archive));
    }
    let plural = if diffs.len() == 1 { "entry" } else { "entries" };
    let mut error = refuse(
        "archive_mismatch",
        format!(
            "the review folder differs from its archive in {} {plural}{more}: {shown}",
            diffs.len()
        ),
        "",
    );
    if let Error::Refused(ref mut refusal) = error {
        refusal.next_step = step;
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashing_stops_at_the_listed_size_and_leaves_the_extra_byte_for_the_caller() {
        let mut file: &[u8] = b"abc!";
        let mut hashing = Hashing::new(&mut file, 3);
        let mut buf = [0; 64];
        assert_eq!(hashing.read(&mut buf).unwrap(), 3);
        assert_eq!(hashing.read(&mut buf).unwrap(), 0);
        assert_eq!(hashing.count, 3);
        assert_eq!(
            hashing.hexdigest(),
            crate::pyfmt::digest::sha256_hex(b"abc")
        );
        assert_eq!(file, b"!");
    }
}
