//! `tarfile.open(path)` followed by `extractall(dest, filter="data")`, CPython 3.14.10, for the
//! one caller that needs it (`compute_archived_bundle_id`, step 2b-iii).
//!
//! What is ported: the method search of `TarFile.open` (`r:*`: gzip, bzip2, lzma, zstd, then
//! plain tar, each failure becoming a line of the final `ReadError`), the `gzip` reading rules
//! ([`super::gzip`]), the header reader (`TarInfo._frombuf` and `_proc_*` for the V7, ustar, GNU
//! long name and long link, and pax extended and global headers), `TarFile.next()` with its
//! rules for a damaged header (an error at the first header, a silent end later), and
//! `extractall`'s per-member work with the `data` filter (`_get_filtered_attrs`) and the
//! `makefile`/`makedir`/`makelink` of regular files, directories and links, errors as Python
//! raises or swallows them (`errorlevel` 1).
//!
//! What is not (a named refusal, `ReadError("workflow-core: ... is not supported ...")`, pinned by
//! the divergence `DIV-TAR-SUBSET`, D-007): bzip2, lzma and zstd streams, GNU sparse members and
//! pax sparse records, and the copy fallback of a hard link whose target is not on disk. None is
//! produced by `tar -czf`, the only writer of `review-bundle.tar.gz`.
//!
//! Positions are file offsets of the decompressed stream; names are raw bytes (`surrogateescape`
//! round-trips bytes, so every operation on a name is a byte operation).

use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::gzip::{self, GzFail};
use super::os::{oserror_class, py_realpath_allow_missing, read_bytes, str_units, strerror};
use super::posixpath::{dirname, join, normpath};
use super::text::{py_repr_code_points, py_repr_str};
use crate::errors::WorkflowError;

const BLOCKSIZE: usize = 512;

fn read_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::stdlib("ReadError", message)
}

fn unsupported(what: &str) -> WorkflowError {
    read_error(format!(
        "workflow-core: {what} is not supported by the Rust port"
    ))
}

/// The bytes of the decompressed archive a reader can get, and what it meets after them.
struct Source {
    data: Vec<u8>,
    fail: Option<GzFail>,
}

impl Source {
    /// `fileobj.read(n)` at `pos`: a short slice at a clean end, the failure when the read
    /// needs a byte the stream cannot give.
    fn read(&self, pos: usize, n: usize) -> Result<&[u8], &GzFail> {
        let end = pos.saturating_add(n);
        if end <= self.data.len() {
            return Ok(&self.data[pos..end]);
        }
        match &self.fail {
            Some(f) => Err(f),
            None => Ok(&self.data[pos.min(self.data.len())..]),
        }
    }
}

/// The exception a failed stream read raises outside `TarFile.next()`'s own `try`.
fn raw(f: &GzFail) -> WorkflowError {
    match f {
        GzFail::BadGzipFile(m) => WorkflowError::stdlib("BadGzipFile", m.clone()),
        GzFail::Eof => WorkflowError::builtin(
            "EOFError",
            "Compressed file ended before the end-of-stream marker was reached",
        ),
        GzFail::Zlib(_) => WorkflowError::stdlib("error", f.message()),
    }
}

/// The same inside `TarFile.next()`: a `zlib.error` becomes a `ReadError`.
fn in_next(f: &GzFail) -> WorkflowError {
    match f {
        GzFail::Zlib(_) => read_error(format!("zlib error: {}", f.message())),
        other => raw(other),
    }
}

#[derive(Debug)]
enum Hdr {
    Empty,
    Truncated,
    EofHeader,
    Invalid(String),
    Subsequent(String),
    Fatal(WorkflowError),
}

impl Hdr {
    fn text(&self) -> String {
        match self {
            Hdr::Empty => "empty header".to_owned(),
            Hdr::Truncated => "truncated header".to_owned(),
            Hdr::EofHeader => "end of file header".to_owned(),
            Hdr::Invalid(m) | Hdr::Subsequent(m) => m.clone(),
            Hdr::Fatal(w) => w.message().to_owned(),
        }
    }
}

fn invalid() -> Hdr {
    Hdr::Invalid("invalid header".to_owned())
}

#[derive(Debug, Clone)]
struct Member {
    name: Vec<u8>,
    mode: i128,
    size: i128,
    typ: u8,
    linkname: Vec<u8>,
    offset: i128,
    offset_data: usize,
}

const REGTYPE: u8 = b'0';
const AREGTYPE: u8 = 0;
const LNKTYPE: u8 = b'1';
const SYMTYPE: u8 = b'2';
const DIRTYPE: u8 = b'5';
const SUPPORTED: &[u8] = b"0\x001256734LKS";

impl Member {
    fn is_reg(&self) -> bool {
        matches!(self.typ, REGTYPE | AREGTYPE | b'7' | b'S')
    }
    fn is_dir(&self) -> bool {
        self.typ == DIRTYPE
    }
    fn is_sym(&self) -> bool {
        self.typ == SYMTYPE
    }
    fn is_lnk(&self) -> bool {
        self.typ == LNKTYPE
    }
    fn supported(&self) -> bool {
        SUPPORTED.contains(&self.typ)
    }
    /// `repr(member.name)`.
    fn name_repr(&self) -> String {
        py_repr_code_points(&str_units(&self.name))
    }
}

/// `nts(s)`: the bytes up to the first NUL.
fn nts(s: &[u8]) -> &[u8] {
    s.split(|b| *b == 0).next().unwrap_or(&[])
}

/// `int(text, 8)` after `str.strip()`, an empty text being `0`: `None` is `ValueError`.
fn int_base8(text: &str) -> Option<i128> {
    let t = super::text::py_strip(text);
    let t = if t.is_empty() { "0" } else { t };
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let rest = rest
        .strip_prefix("0o")
        .or_else(|| rest.strip_prefix("0O"))
        .unwrap_or(rest);
    if rest.is_empty() || rest.starts_with('_') || rest.ends_with('_') || rest.contains("__") {
        return None;
    }
    let mut n: i128 = 0;
    for c in rest.bytes().filter(|b| *b != b'_') {
        if !(b'0'..=b'7').contains(&c) {
            return None;
        }
        n = n.saturating_mul(8).saturating_add(i128::from(c - b'0'));
    }
    Some(if neg { -n } else { n })
}

/// `nti(s)`: a number field, octal text or the base-256 form.
fn nti(s: &[u8]) -> Result<i128, Hdr> {
    if s[0] == 0o200 || s[0] == 0o377 {
        let mut n: i128 = 0;
        for b in &s[1..] {
            n = n
                .checked_shl(8)
                .unwrap_or(i128::MAX)
                .saturating_add(i128::from(*b));
        }
        if s[0] == 0o377 {
            let span = 1i128
                .checked_shl(8 * (s.len() as u32 - 1))
                .unwrap_or(i128::MAX);
            n = -(span.saturating_sub(n));
        }
        return Ok(n);
    }
    let t = nts(s);
    if !t.is_ascii() {
        return Err(invalid());
    }
    let text = std::str::from_utf8(t).expect("ascii");
    int_base8(text).ok_or_else(invalid)
}

fn block(count: i128) -> Result<i128, Hdr> {
    if count < 0 {
        return Err(Hdr::Invalid("invalid offset".to_owned()));
    }
    Ok((count + 511) / 512 * 512)
}

/// `str.rstrip("/")` on bytes.
fn rstrip_slash(name: &[u8]) -> &[u8] {
    let mut n = name.len();
    while n > 0 && name[n - 1] == b'/' {
        n -= 1;
    }
    &name[..n]
}

struct TarFile<'a> {
    src: &'a Source,
    /// `fileobj.tell()`.
    fpos: usize,
    /// `TarFile.offset`.
    offset: i128,
    pax: Vec<(Vec<u8>, Vec<u8>)>,
    members: Vec<Member>,
    loaded: bool,
}

fn pax_set(list: &mut Vec<(Vec<u8>, Vec<u8>)>, key: Vec<u8>, value: Vec<u8>) {
    match list.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => list.push((key, value)),
    }
}

/// `int(value)` of a pax number as `_apply_pax_info` reads it: a `ValueError` is `0`.
fn pax_int(value: &[u8]) -> i128 {
    let Ok(text) = std::str::from_utf8(value) else {
        return 0;
    };
    match super::conv::py_int_from_str(text) {
        Ok(n) => {
            let m: i128 = n.digits.parse().unwrap_or(i128::MAX);
            if n.neg {
                -m
            } else {
                m
            }
        }
        Err(_) => 0,
    }
}

impl Member {
    /// `_apply_pax_info`: the fields a pax header replaces.
    fn apply_pax(&mut self, headers: &[(Vec<u8>, Vec<u8>)]) {
        for (key, value) in headers {
            match key.as_slice() {
                b"path" => self.name = rstrip_slash(value).to_vec(),
                b"linkpath" => self.linkname = value.clone(),
                b"size" => self.size = pax_int(value),
                _ => {}
            }
        }
    }
}

impl<'a> TarFile<'a> {
    fn read(&mut self, n: usize) -> Result<&'a [u8], Hdr> {
        let src: &'a Source = self.src;
        let got = src.read(self.fpos, n).map_err(|f| Hdr::Fatal(in_next(f)))?;
        self.fpos += got.len();
        Ok(got)
    }

    /// `_safe_read(fileobj, size)`.
    fn safe_read(&mut self, size: i128) -> Result<&'a [u8], Hdr> {
        let n = usize::try_from(size).unwrap_or(usize::MAX);
        self.read(n)
    }

    /// `TarInfo._frombuf`.
    fn frombuf(buf: &[u8], dircheck: bool) -> Result<Member, Hdr> {
        if buf.is_empty() {
            return Err(Hdr::Empty);
        }
        if buf.len() != BLOCKSIZE {
            return Err(Hdr::Truncated);
        }
        if buf.iter().all(|b| *b == 0) {
            return Err(Hdr::EofHeader);
        }
        let chksum = nti(&buf[148..156])?;
        let rest: i128 = buf[..148].iter().map(|b| i128::from(*b)).sum::<i128>()
            + buf[156..].iter().map(|b| i128::from(*b)).sum::<i128>();
        let signed: i128 = buf[..148]
            .iter()
            .map(|b| i128::from(*b as i8))
            .sum::<i128>()
            + buf[156..]
                .iter()
                .map(|b| i128::from(*b as i8))
                .sum::<i128>();
        if chksum != 256 + rest && chksum != 256 + signed {
            return Err(Hdr::Invalid("bad checksum".to_owned()));
        }
        let mut name = nts(&buf[0..100]).to_vec();
        let mode = nti(&buf[100..108])?;
        nti(&buf[108..116])?;
        nti(&buf[116..124])?;
        let size = nti(&buf[124..136])?;
        nti(&buf[136..148])?;
        let mut typ = buf[156];
        let linkname = nts(&buf[157..257]).to_vec();
        nti(&buf[329..337])?;
        nti(&buf[337..345])?;
        let prefix = nts(&buf[345..500]);
        if dircheck && typ == AREGTYPE && name.ends_with(b"/") {
            typ = DIRTYPE;
        }
        if typ == DIRTYPE {
            name = rstrip_slash(&name).to_vec();
        }
        if !prefix.is_empty() && !matches!(typ, b'L' | b'K' | b'S') {
            let mut full = prefix.to_vec();
            full.push(b'/');
            full.extend_from_slice(&name);
            name = full;
        }
        Ok(Member {
            name,
            mode,
            size,
            typ,
            linkname,
            offset: 0,
            offset_data: 0,
        })
    }

    /// `TarInfo._fromtarfile`.
    fn fromtarfile(&mut self, dircheck: bool) -> Result<Member, Hdr> {
        let buf = self.read(BLOCKSIZE)?;
        let mut m = Self::frombuf(buf, dircheck)?;
        m.offset = (self.fpos - BLOCKSIZE) as i128;
        self.proc_member(m)
    }

    fn proc_member(&mut self, m: Member) -> Result<Member, Hdr> {
        match m.typ {
            b'L' | b'K' => self.proc_gnulong(m),
            b'S' => Err(Hdr::Fatal(unsupported("a GNU sparse member"))),
            b'x' | b'g' | b'X' => self.proc_pax(m),
            _ => self.proc_builtin(m),
        }
    }

    fn proc_builtin(&mut self, mut m: Member) -> Result<Member, Hdr> {
        m.offset_data = self.fpos;
        let mut offset = self.fpos as i128;
        if m.is_reg() || !m.supported() {
            offset += block(m.size)?;
        }
        self.offset = offset;
        let global = self.pax.clone();
        m.apply_pax(&global);
        if m.is_dir() {
            m.name = rstrip_slash(&m.name).to_vec();
        }
        Ok(m)
    }

    fn subsequent(&mut self) -> Result<Member, Hdr> {
        self.fromtarfile(false).map_err(|e| match e {
            Hdr::Fatal(w) => Hdr::Fatal(w),
            other => Hdr::Subsequent(other.text()),
        })
    }

    fn proc_gnulong(&mut self, m: Member) -> Result<Member, Hdr> {
        let buf = self.safe_read(block(m.size)?)?;
        let mut next = self.subsequent()?;
        next.offset = m.offset;
        if m.typ == b'L' {
            next.name = nts(buf).to_vec();
        } else {
            next.linkname = nts(buf).to_vec();
        }
        if next.is_dir() {
            if let Some(stripped) = next.name.strip_suffix(b"/") {
                next.name = stripped.to_vec();
            }
        }
        Ok(next)
    }

    fn proc_pax(&mut self, m: Member) -> Result<Member, Hdr> {
        let buf = self.safe_read(block(m.size)?)?;
        // a global record is merged into the reader's own headers before the member after it is
        // read (that member applies them); an extended one is a copy
        let mut headers = self.pax.clone();
        let mut pos = 0usize;
        let mut records: Vec<(&[u8], &[u8])> = Vec::new();
        while buf.len() > pos && buf[pos] != 0 {
            let digits = buf[pos..].iter().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 || digits > 20 || buf.get(pos + digits) != Some(&b' ') {
                return Err(invalid());
            }
            let length: u128 = std::str::from_utf8(&buf[pos..pos + digits])
                .expect("digits")
                .parse()
                .expect("at most 20 digits");
            if length < 5 || (pos as u128) + length > buf.len() as u128 {
                return Err(invalid());
            }
            let length = length as usize;
            let end = pos + length - 1;
            let from = (pos + digits + 1).min(end);
            let kv = &buf[from..end];
            let (key, rest) = match kv.iter().position(|b| *b == b'=') {
                Some(i) => (&kv[..i], Some(&kv[i + 1..])),
                None => (kv, None),
            };
            if key.is_empty() || rest.is_none() || buf[end] != 0x0a {
                return Err(invalid());
            }
            records.push((key, rest.expect("checked")));
            pos += length;
        }
        for (key, value) in records {
            pax_set(&mut headers, key.to_vec(), value.to_vec());
        }
        if m.typ == b'g' {
            self.pax = headers.clone();
        }
        let mut next = self.subsequent()?;
        if headers.iter().any(|(k, _)| k.starts_with(b"GNU.sparse.")) {
            return Err(Hdr::Fatal(unsupported("a GNU sparse pax record")));
        }
        if m.typ == b'g' {
            return Ok(next);
        }
        if m.typ == b'x' || m.typ == b'X' {
            next.apply_pax(&headers);
            if let Some((_, size)) = headers.iter().find(|(k, _)| k == b"size") {
                let mut offset = next.offset + BLOCKSIZE as i128;
                if next.is_reg() || !next.supported() {
                    offset += block(pax_int(size))?;
                }
                self.offset = offset;
            }
            next.offset = m.offset;
        }
        Ok(next)
    }

    /// `TarFile.next()`.
    fn next(&mut self) -> Result<Option<Member>, WorkflowError> {
        if self.offset != self.fpos as i128 {
            if self.offset == 0 {
                return Ok(None);
            }
            let at = usize::try_from(self.offset - 1).unwrap_or(usize::MAX);
            match self.src.read(at, 1) {
                Err(f) => return Err(raw(f)),
                Ok([]) => return Err(read_error("unexpected end of data")),
                Ok(_) => self.fpos = at + 1,
            }
        }
        let found = match self.fromtarfile(true) {
            Ok(m) => Some(m),
            Err(Hdr::EofHeader) => None,
            Err(Hdr::Invalid(e)) if self.offset == 0 => return Err(read_error(e)),
            Err(Hdr::Empty) if self.offset == 0 => return Err(read_error("empty file")),
            Err(Hdr::Truncated) if self.offset == 0 => return Err(read_error("truncated header")),
            Err(Hdr::Subsequent(e)) => return Err(read_error(e)),
            Err(Hdr::Fatal(w)) => return Err(w),
            Err(_) => None,
        };
        match &found {
            Some(m) => self.members.push(m.clone()),
            None => self.loaded = true,
        }
        Ok(found)
    }
}

// ---- opening ------------------------------------------------------------------------------

/// `TarFile.open(name)` mode `r:*`: the first method that opens wins; each failing method adds a
/// line `- method <name>: <repr of the error>`.
fn open_failure(lines: &[String]) -> WorkflowError {
    read_error(format!(
        "file could not be opened successfully:\n{}",
        lines.join("\n")
    ))
}

fn method_line(method: &str, message: &str) -> String {
    format!("- method {method}: ReadError({})", py_repr_str(message))
}

enum Opened {
    Tar,
    Failed(String),
    Raise(WorkflowError),
}

/// `TarFile.__init__` over `src`: the first member is read at once.
fn taropen(src: &Source) -> Opened {
    let mut tf = TarFile {
        src,
        fpos: 0,
        offset: 0,
        pax: Vec::new(),
        members: Vec::new(),
        loaded: false,
    };
    match tf.next() {
        Ok(_) => Opened::Tar,
        Err(e) if e.class() == "ReadError" && !e.message().starts_with("workflow-core:") => {
            Opened::Failed(e.message().to_owned())
        }
        Err(e) => Opened::Raise(e),
    }
}

/// Open `raw` as the `r:*` search does. `Err` is what `tarfile.open` raises.
fn open_archive(raw_bytes: &[u8], source: &mut Option<Source>) -> Result<(), WorkflowError> {
    let mut lines = Vec::new();
    // gzip
    let decoded = gzip::decode(raw_bytes);
    let gz = Source {
        data: decoded.data,
        fail: decoded.fail,
    };
    match taropen(&gz) {
        Opened::Tar => {
            *source = Some(gz);
            return Ok(());
        }
        Opened::Failed(m) => lines.push(method_line("gz", &m)),
        Opened::Raise(e) => {
            if e.class() == "BadGzipFile" {
                lines.push(method_line("gz", "not a gzip file"));
            } else {
                return Err(e);
            }
        }
    }
    // bzip2, lzma, zstd: a stream with their magic is not read; anything else fails at the first read
    for (name, magic, text) in [
        ("bz2", &b"BZh"[..], "not a bzip2 file"),
        ("xz", &b"\xfd7zXZ\x00"[..], "not an lzma file"),
        ("zst", &b"\x28\xb5\x2f\xfd"[..], "not a zstd file"),
    ] {
        if raw_bytes.starts_with(magic) {
            return Err(unsupported(&format!("a {name} archive")));
        }
        lines.push(method_line(name, text));
    }
    // plain tar
    let plain = Source {
        data: raw_bytes.to_vec(),
        fail: None,
    };
    match taropen(&plain) {
        Opened::Tar => {
            *source = Some(plain);
            Ok(())
        }
        Opened::Failed(m) => {
            lines.push(method_line("tar", &m));
            Err(open_failure(&lines))
        }
        Opened::Raise(e) => Err(e),
    }
}

// ---- extraction ---------------------------------------------------------------------------

fn text_of(bytes: &[u8]) -> String {
    py_repr_code_points(&str_units(bytes))
}

fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
}

/// `os.path.commonpath([target, dest]) == dest` for two normalised absolute paths.
fn inside(target: &[u8], dest: &[u8]) -> bool {
    let comps = |p: &[u8]| -> Vec<Vec<u8>> {
        p.split(|b| *b == b'/')
            .filter(|c| !c.is_empty() && *c != b".")
            .map(<[u8]>::to_vec)
            .collect()
    };
    let (t, d) = (comps(target), comps(dest));
    t.len() >= d.len() && t[..d.len()] == d[..]
}

struct Filtered {
    name: Vec<u8>,
    mode: Option<i128>,
    linkname: Vec<u8>,
}

fn realpath(bytes: &[u8]) -> Result<Vec<u8>, WorkflowError> {
    py_realpath_allow_missing(&path_of(bytes)).map(|p| p.into_os_string().into_vec())
}

/// `tarfile.data_filter` / `_get_filtered_attrs(member, dest_path, for_data=True)`.
fn data_filter(m: &Member, dest: &[u8]) -> Result<Filtered, WorkflowError> {
    let filter_error = |class: &'static str, text: String| WorkflowError::stdlib(class, text);
    let dest_real = realpath(dest)?;
    let mut name = m.name.clone();
    if name.starts_with(b"/") {
        name = m.name.iter().skip_while(|b| **b == b'/').copied().collect();
    }
    if name.split(|b| *b == b'/').any(|c| c == b"..") {
        let normalized = normpath(&name);
        if normalized != name {
            name = normalized;
        }
    }
    let target = realpath(&join(&dest_real, &[&name]))?;
    let outside = |target: &[u8]| {
        filter_error(
            "OutsideDestinationError",
            format!(
                "{} would be extracted to {}, which is outside the destination",
                m.name_repr(),
                text_of(target)
            ),
        )
    };
    if !inside(&target, &dest_real) {
        return Err(outside(&target));
    }
    if (m.is_lnk() || m.is_sym()) && normpath(&name) == b"." {
        return Err(outside(&target));
    }
    let mut mode = m.mode & 0o755;
    let new_mode = if m.is_reg() || m.is_lnk() {
        if mode & 0o100 == 0 {
            mode &= !0o111;
        }
        mode |= 0o600;
        Some(mode)
    } else if m.is_dir() || m.is_sym() {
        None
    } else {
        return Err(filter_error(
            "SpecialFileError",
            format!("{} is a special file", m.name_repr()),
        ));
    };
    let mut linkname = m.linkname.clone();
    if m.is_lnk() || m.is_sym() {
        if linkname.starts_with(b"/") {
            return Err(filter_error(
                "AbsoluteLinkError",
                format!("{} is a link to an absolute path", m.name_repr()),
            ));
        }
        let normalized = normpath(&linkname);
        linkname = normalized.clone();
        let link_target = if m.is_sym() {
            let link_dir = dirname(rstrip_slash(&name));
            join(&dest_real, &[&link_dir, &normalized])
        } else {
            join(&dest_real, &[&normalized])
        };
        let link_target = realpath(&link_target)?;
        if !inside(&link_target, &dest_real) {
            return Err(filter_error(
                "LinkOutsideDestinationError",
                format!(
                    "{} would link to {}, which is outside the destination",
                    m.name_repr(),
                    text_of(&link_target)
                ),
            ));
        }
    }
    Ok(Filtered {
        name,
        mode: new_mode,
        linkname,
    })
}

/// An `OSError` of a call on `target` (the raw `os.path.join` text, which `pathlib` would
/// normalise).
fn os_error(e: &io::Error, target: &[u8]) -> WorkflowError {
    let errno = e.raw_os_error().unwrap_or(0);
    WorkflowError::builtin(
        oserror_class(errno),
        format!("[Errno {errno}] {}: {}", strerror(errno), text_of(target)),
    )
}

fn lexists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// `os.makedirs(path, exist_ok=True)`.
fn makedirs(path: &[u8]) -> Result<(), WorkflowError> {
    let p = path_of(path);
    if fs::create_dir_all(&p).is_ok() {
        return Ok(());
    }
    // find the failing component to name it as `os.makedirs` does
    let mut cur: Vec<u8> = Vec::new();
    for (i, comp) in path.split(|b| *b == b'/').enumerate() {
        if i > 0 {
            cur.push(b'/');
        }
        cur.extend_from_slice(comp);
        if comp.is_empty() {
            continue;
        }
        let cp = path_of(&cur);
        if let Err(e) = fs::create_dir(&cp) {
            if !cp.is_dir() {
                return Err(os_error(&e, &cur));
            }
        }
    }
    Ok(())
}

struct Extraction<'a> {
    tf: TarFile<'a>,
    dest: Vec<u8>,
}

/// What a link member's extraction came to.
enum Linked {
    /// The link or the copy that replaced it is in place.
    Done,
    /// An `ExtractError` that `errorlevel` 1 does not raise: the member is skipped.
    Skipped,
}

/// Whether a failure of the filter is one `makelink_with_filter` turns into a `LinkFallbackError`
/// (`_FILTER_ERRORS`: `FilterError`, `OSError`, `ExtractError`).
fn is_filter_failure(e: &WorkflowError) -> bool {
    matches!(
        e.class(),
        "OutsideDestinationError"
            | "SpecialFileError"
            | "AbsoluteLinkError"
            | "AbsolutePathError"
            | "LinkOutsideDestinationError"
            | "LinkFallbackError"
            | "ExtractError"
    ) || e.is_a("OSError")
}

impl Extraction<'_> {
    /// `TarFile._extract_one` for a filtered member: the target is `dest / name`.
    fn extract_one(&mut self, m: &Member, f: &Filtered) -> Result<(), WorkflowError> {
        let joined = join(&self.dest, &[&f.name]);
        let target = rstrip_slash(&joined).to_vec();
        self.extract_member(m, f, &target, true)
    }

    /// `TarFile._extract_member` (the attributes are set): `direct` is whether the member has a
    /// `_link_target` (only a member `extractall` filtered itself has one).
    fn extract_member(
        &mut self,
        m: &Member,
        f: &Filtered,
        target: &[u8],
        direct: bool,
    ) -> Result<(), WorkflowError> {
        let upper = dirname(target);
        if !upper.is_empty() && !path_of(&upper).exists() {
            makedirs(&upper)?;
        }
        let tp = path_of(target);
        if m.is_reg() {
            self.makefile(m, target)?;
        } else if m.is_dir() {
            // `f.mode` is `None` for a directory: `os.mkdir(target)`
            match fs::create_dir(&tp) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(17) => {
                    if !tp.is_dir() {
                        return Err(os_error(&e, target));
                    }
                }
                Err(e) => return Err(os_error(&e, target)),
            }
        } else if m.is_lnk() || m.is_sym() {
            if matches!(self.makelink(m, f, target, direct)?, Linked::Skipped) {
                return Ok(());
            }
        } else {
            self.makefile(m, target)?;
        }
        // chmod and utime: a failure is an `ExtractError`, not raised at `errorlevel` 1
        if !m.is_sym() {
            if let Some(mode) = f.mode {
                let _ = fs::set_permissions(&tp, fs::Permissions::from_mode(mode as u32));
            }
        }
        Ok(())
    }

    /// `TarFile.makefile`: the member's bytes, `ReadError` when the archive ends early.
    fn makefile(&mut self, m: &Member, target: &[u8]) -> Result<(), WorkflowError> {
        use std::io::Write;
        let tp = path_of(target);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o666)
            .open(&tp)
            .map_err(|e| os_error(&e, target))?;
        let size = usize::try_from(m.size).unwrap_or(usize::MAX);
        let src: &Source = self.tf.src;
        let data = src.read(m.offset_data, size).map_err(raw)?;
        if data.len() < size {
            // copyfileobj writes the blocks it read before it finds the short one
            let _ = file.write_all(data);
            return Err(read_error("unexpected end of data"));
        }
        file.write_all(data).map_err(|e| os_error(&e, target))
    }

    /// `TarFile.makelink_with_filter` for a filtered link member.
    fn makelink(
        &mut self,
        m: &Member,
        f: &Filtered,
        target: &[u8],
        direct: bool,
    ) -> Result<Linked, WorkflowError> {
        let tp = path_of(target);
        // the direct attempt; any failure of it sends the member to the copy fallback and makes a
        // missing target an `ExtractError` instead of a `KeyError`
        let mut failed = !direct && m.is_lnk();
        if m.is_sym() {
            let attempt = (|| -> io::Result<()> {
                if lexists(&tp) {
                    fs::remove_file(&tp)?;
                }
                symlink(path_of(&f.linkname), &tp)
            })();
            if attempt.is_ok() {
                return Ok(Linked::Done);
            }
            failed = true;
        } else if direct {
            let link_target = join(&self.dest, &[&f.linkname]);
            let lt = path_of(&link_target);
            if lt.exists() {
                let attempt = (|| -> io::Result<()> {
                    if lexists(&tp) {
                        fs::remove_file(&tp)?;
                    }
                    fs::hard_link(
                        path_of(
                            &realpath(&link_target).map_err(|_| io::Error::from_raw_os_error(2))?,
                        ),
                        &tp,
                    )
                })();
                if attempt.is_ok() {
                    return Ok(Linked::Done);
                }
                failed = true;
            }
        }
        // `_find_link_target`: `getmembers()` reads the rest of the archive first
        while self.tf.next()?.is_some() {}
        let (wanted, before) = if m.is_sym() {
            let dir = dirname(&f.name);
            let joined: Vec<u8> = [&dir[..], &f.linkname[..]]
                .iter()
                .filter(|p| !p.is_empty())
                .fold(Vec::new(), |mut acc, p| {
                    if !acc.is_empty() {
                        acc.push(b'/');
                    }
                    acc.extend_from_slice(p);
                    acc
                });
            (normpath(&joined), self.tf.members.len())
        } else {
            let at = self
                .tf
                .members
                .iter()
                .position(|o| o.offset == m.offset)
                .unwrap_or(0);
            (normpath(&f.linkname), at)
        };
        let found = self.tf.members[..before]
            .iter()
            .rev()
            .find(|o| normpath(&o.name) == wanted)
            .cloned();
        let Some(unfiltered) = found else {
            if failed {
                return Ok(Linked::Skipped);
            }
            return Err(WorkflowError::builtin(
                "KeyError",
                py_repr_str(&format!(
                    "linkname {} not found",
                    text_of(if m.is_sym() { &wanted } else { &f.linkname })
                )),
            ));
        };
        // the copy is checked as a member of the link's name, then as itself
        let mut renamed = unfiltered.clone();
        renamed.name = f.name.clone();
        let checked =
            data_filter(&renamed, &self.dest).and_then(|_| data_filter(&unfiltered, &self.dest));
        let filtered = match checked {
            Ok(x) => x,
            Err(e) if is_filter_failure(&e) => {
                return Err(WorkflowError::stdlib(
                    "LinkFallbackError",
                    format!(
                        "link {} would be extracted as a copy of {}, which was rejected",
                        text_of(&f.name),
                        text_of(&unfiltered.name)
                    ),
                ))
            }
            Err(e) => return Err(e),
        };
        self.extract_member(&unfiltered, &filtered, target, false)?;
        Ok(Linked::Done)
    }
}

/// `tarfile.open(archive)` then `extractall(dest, filter="data")`.
pub fn extract_data(archive: &Path, dest: &Path) -> Result<(), WorkflowError> {
    let bytes = read_bytes(archive).map_err(|f| f.exception(archive))?;
    let mut source = None;
    open_archive(&bytes, &mut source)?;
    let source = source.expect("an opened archive has a source");
    // the first member is read again from a fresh reader: `open_archive` only proved it opens
    let mut ex = Extraction {
        tf: TarFile {
            src: &source,
            fpos: 0,
            offset: 0,
            pax: Vec::new(),
            members: Vec::new(),
            loaded: false,
        },
        dest: dest.as_os_str().as_bytes().to_vec(),
    };
    ex.tf.next()?;
    let mut index = 0usize;
    loop {
        let member = if index < ex.tf.members.len() {
            ex.tf.members[index].clone()
        } else if !ex.tf.loaded {
            match ex.tf.next()? {
                Some(m) => m,
                None => break,
            }
        } else {
            break;
        };
        index += 1;
        let filtered = data_filter(&member, &ex.dest)?;
        ex.extract_one(&member, &filtered)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_fields() {
        assert_eq!(int_base8("0000644"), Some(0o644));
        assert_eq!(int_base8(" 17 "), Some(0o17));
        assert_eq!(int_base8(""), Some(0));
        assert_eq!(int_base8("0o17"), Some(0o17));
        assert_eq!(int_base8("1_7"), Some(0o17));
        assert_eq!(int_base8("18"), None);
        assert_eq!(int_base8("1__7"), None);
        assert_eq!(int_base8("-7"), Some(-7));
    }

    #[test]
    fn base_256_numbers() {
        let mut f = [0u8; 12];
        f[0] = 0o200;
        f[11] = 5;
        assert_eq!(nti(&f).unwrap(), 5);
        let mut g = [0xffu8; 12];
        g[11] = 0xfb;
        assert_eq!(nti(&g).unwrap(), -5);
    }

    #[test]
    fn inside_is_component_wise() {
        assert!(inside(b"/t/x", b"/t"));
        assert!(inside(b"/t", b"/t"));
        assert!(!inside(b"/tx", b"/t"));
        assert!(inside(b"/a", b"/"));
    }
}
