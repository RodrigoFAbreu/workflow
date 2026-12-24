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
use std::io::{self, BufReader, Cursor, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::gzip::{GzipError, GzipFile};
use super::os::{
    oserror, oserror_class, py_realpath_allow_missing, read_bytes, str_units, strerror,
};
use super::posixpath::{dirname, join, normpath, split};
use super::text::{py_repr_code_points, py_repr_str};
use crate::errors::WorkflowError;

use crate::tar_header::{checksums, nts, number, BLOCKSIZE, RECORDSIZE};

fn read_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::stdlib("ReadError", message)
}

fn unsupported(what: &str) -> WorkflowError {
    read_error(format!(
        "workflow-core: {what} is not supported by the Rust port"
    ))
}

/// The archive as a file object: the plain file, or `GzipFile` over it.
enum File<'a> {
    Plain { data: &'a [u8], pos: usize },
    Gz(Box<GzipFile<Cursor<&'a [u8]>>>),
    Stream(StreamFile<'a>),
}

struct StreamFile<'a> {
    input: BufReader<&'a mut dyn Read>,
    pos: usize,
}

impl Read for StreamFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.pos += n;
        Ok(n)
    }
}

enum FileFail {
    Gzip(GzipError),
    Io(io::Error),
    BackwardSeek,
}

impl File<'_> {
    /// `fileobj.read(n)`: a short result at the end of the file, the failure the stream raises.
    fn read(&mut self, n: usize) -> Result<Vec<u8>, FileFail> {
        match self {
            File::Plain { data, pos } => {
                let start = (*pos).min(data.len());
                let end = start.saturating_add(n).min(data.len());
                if *pos <= data.len() {
                    *pos = end;
                }
                Ok(data[start..end].to_vec())
            }
            File::Gz(g) => g.read(n).map_err(FileFail::Gzip),
            File::Stream(s) => {
                let mut out = Vec::new();
                s.take(n as u64)
                    .read_to_end(&mut out)
                    .map_err(FileFail::Io)?;
                Ok(out)
            }
        }
    }

    /// `fileobj.seek(target)`.
    fn seek(&mut self, target: u64) -> Result<(), FileFail> {
        match self {
            File::Plain { pos, .. } => {
                *pos = usize::try_from(target).unwrap_or(usize::MAX);
                Ok(())
            }
            File::Gz(g) => {
                let target = i64::try_from(target).unwrap_or(i64::MAX);
                g.seek(target).map_err(FileFail::Gzip)
            }
            File::Stream(s) => {
                let left = target
                    .checked_sub(s.pos as u64)
                    .ok_or(FileFail::BackwardSeek)?;
                io::copy(&mut s.take(left), &mut io::sink()).map_err(FileFail::Io)?;
                Ok(())
            }
        }
    }

    /// `fileobj.tell()`.
    fn tell(&self) -> usize {
        match self {
            File::Plain { pos, .. } => *pos,
            File::Gz(g) => usize::try_from(g.tell()).unwrap_or(usize::MAX),
            File::Stream(s) => s.pos,
        }
    }
}

/// The exception a failed stream read raises outside `TarFile.next()`'s own `try`.
fn raw(f: &FileFail) -> WorkflowError {
    match f {
        FileFail::Gzip(GzipError::Os(error)) | FileFail::Io(error) => oserror(error, None, None),
        FileFail::Gzip(e @ GzipError::Eof) => WorkflowError::builtin(e.class(), e.message()),
        FileFail::Gzip(e) => WorkflowError::stdlib(e.class(), e.message()),
        FileFail::BackwardSeek => {
            WorkflowError::stdlib("StreamError", "seeking backwards is not allowed")
        }
    }
}

/// The same inside `TarFile.next()`: a `zlib.error` becomes a `ReadError`.
fn in_next(f: &FileFail) -> WorkflowError {
    match f {
        FileFail::Gzip(z @ GzipError::Zlib(_)) => {
            read_error(format!("zlib error: {}", z.message()))
        }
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

fn nti(s: &[u8]) -> Result<i128, Hdr> {
    number(s).ok_or_else(invalid)
}

fn block(count: i128) -> Result<i128, Hdr> {
    if count < 0 {
        return Err(Hdr::Invalid("invalid offset".to_owned()));
    }
    Ok(count.saturating_add(511) / 512 * 512)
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
    file: File<'a>,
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
    fn read(&mut self, n: usize) -> Result<Vec<u8>, Hdr> {
        self.file.read(n).map_err(|f| Hdr::Fatal(in_next(&f)))
    }

    /// `_safe_read(fileobj, size)`: in chunks of 1 MiB, so that a huge size field reads what the
    /// file has and no more.
    fn safe_read(&mut self, size: i128) -> Result<Vec<u8>, Hdr> {
        const CHUNK: usize = 1 << 20;
        let mut left = usize::try_from(size).unwrap_or(usize::MAX);
        if left <= CHUNK {
            return self.read(left);
        }
        let mut out = Vec::new();
        while left > 0 {
            let chunk = self.read(left.min(CHUNK))?;
            if chunk.is_empty() {
                break;
            }
            left -= chunk.len();
            out.extend(chunk);
        }
        Ok(out)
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
        let (unsigned, signed) = checksums(buf);
        if chksum != unsigned && chksum != signed {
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
        let mut m = Self::frombuf(&buf, dircheck)?;
        m.offset = (self.file.tell() - BLOCKSIZE) as i128;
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
        m.offset_data = self.file.tell();
        let mut offset = self.file.tell() as i128;
        if m.is_reg() || !m.supported() {
            offset = offset.saturating_add(block(m.size)?);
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
            next.name = nts(&buf).to_vec();
        } else {
            next.linkname = nts(&buf).to_vec();
        }
        if next.is_dir() {
            if let Some(stripped) = next.name.strip_suffix(b"/") {
                next.name = stripped.to_vec();
            }
        }
        Ok(next)
    }

    fn proc_pax(&mut self, m: Member) -> Result<Member, Hdr> {
        let owned = self.safe_read(block(m.size)?)?;
        let buf: &[u8] = &owned;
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
                let mut offset = next.offset.saturating_add(BLOCKSIZE as i128);
                if next.is_reg() || !next.supported() {
                    offset = offset.saturating_add(block(pax_int(size))?);
                }
                self.offset = offset;
            }
            next.offset = m.offset;
        }
        Ok(next)
    }

    /// `TarFile.next()`.
    fn next(&mut self) -> Result<Option<Member>, WorkflowError> {
        if self.offset != self.file.tell() as i128 {
            if self.offset == 0 {
                return Ok(None);
            }
            let at = u64::try_from(self.offset - 1).unwrap_or(u64::MAX);
            self.file.seek(at).map_err(|f| raw(&f))?;
            if self.file.read(1).map_err(|f| raw(&f))?.is_empty() {
                return Err(read_error("unexpected end of data"));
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
            Some(m) if !matches!(self.file, File::Stream(_)) => self.members.push(m.clone()),
            Some(_) => {}
            None => self.loaded = true,
        }
        Ok(found)
    }
}

/// A member of a forward-only tar stream, without extracting anything to disk.
pub(crate) struct StreamMember(Member);

impl StreamMember {
    pub fn name(&self) -> &[u8] {
        &self.0.name
    }

    pub fn linkname(&self) -> &[u8] {
        &self.0.linkname
    }

    pub fn size(&self) -> i128 {
        self.0.size
    }

    pub fn is_dir(&self) -> bool {
        self.0.is_dir()
    }

    pub fn is_sym(&self) -> bool {
        self.0.is_sym()
    }

    pub fn is_reg(&self) -> bool {
        self.0.is_reg()
    }
}

/// The uncompressed `r|` path used over the output of the external decompressor.
pub(crate) struct StreamArchive<'a> {
    tar: TarFile<'a>,
    first: Option<Member>,
}

impl<'a> StreamArchive<'a> {
    pub fn new(input: &'a mut dyn Read) -> Result<Self, WorkflowError> {
        let mut tar = TarFile {
            file: File::Stream(StreamFile {
                input: BufReader::with_capacity(RECORDSIZE, input),
                pos: 0,
            }),
            offset: 0,
            pax: Vec::new(),
            members: Vec::new(),
            loaded: false,
        };
        let first = tar.next()?;
        Ok(Self { tar, first })
    }

    pub fn next_member(&mut self) -> Result<Option<StreamMember>, WorkflowError> {
        if let Some(first) = self.first.take() {
            return Ok(Some(StreamMember(first)));
        }
        if self.tar.loaded {
            return Ok(None);
        }
        self.tar.next().map(|member| member.map(StreamMember))
    }

    pub fn contents(&mut self, member: &StreamMember) -> impl Read + '_ + use<'_, 'a> {
        let File::Stream(input) = &mut self.tar.file else {
            unreachable!("stream archive always reads a stream");
        };
        input.take(u64::try_from(member.size()).unwrap_or(0))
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

enum TarOpen {
    /// A `ReadError` of the method: its text is a line of the final error.
    Failed(String),
    Raise(WorkflowError),
}

/// `TarFile.__init__` over `file`: the first member is read at once.
fn taropen(file: File<'_>) -> Result<TarFile<'_>, TarOpen> {
    let mut tf = TarFile {
        file,
        offset: 0,
        pax: Vec::new(),
        members: Vec::new(),
        loaded: false,
    };
    match tf.next() {
        Ok(_) => Ok(tf),
        Err(e) if e.class() == "ReadError" && !e.message().starts_with("workflow-core:") => {
            Err(TarOpen::Failed(e.message().to_owned()))
        }
        Err(e) => Err(TarOpen::Raise(e)),
    }
}

/// What `LZMAFile(path)` (format auto: xz, else the legacy `lzma_alone`) does with `raw`, as far
/// as it matters to `tarfile`: the tar reader asks for 512 bytes.
enum Lzma {
    /// An `LZMAError` or `EOFError`: `ReadError("not an lzma file")`.
    Refused,
    /// A clean end with no bytes: the tar reader's `ReadError("empty file")`.
    Empty,
    /// A stream that carries data: not read by the port.
    Unsupported,
}

/// A legacy `.lzma` header is 13 bytes (properties, dictionary size, uncompressed size) and a
/// stream of size 0 is that header and the 5 bytes of the range coder; anything after it is read
/// as the next stream, and a next stream that is not valid is trailing data, ignored. A tar
/// header whose name is one character long starts like such a stream (`d`, then zeros).
fn lzma_probe(raw: &[u8]) -> Lzma {
    let mut pos = 0usize;
    loop {
        let rest = &raw[pos..];
        if rest.is_empty() && pos > 0 {
            return Lzma::Empty;
        }
        if rest.starts_with(b"\xfd7zXZ\x00") {
            return Lzma::Unsupported;
        }
        let refused = |first: bool| if first { Lzma::Refused } else { Lzma::Empty };
        if rest.len() < 13 {
            return Lzma::Refused;
        }
        let size = u64::from_le_bytes(rest[5..13].try_into().expect("8 bytes"));
        // liblzma's picky `lzma_alone` header: the properties (`lc + lp <= 4`), the dictionary size
        // (`0`, `2^n`, `2^n + 2^(n-1)` or `u32::MAX`) and the uncompressed size
        let props = rest[0];
        let dict = u32::from_le_bytes(rest[1..5].try_into().expect("4 bytes"));
        let mut rounded = dict.wrapping_sub(1);
        for shift in [2, 3, 4, 8, 16] {
            rounded |= rounded >> shift;
        }
        let dict_ok = dict == u32::MAX || rounded.wrapping_add(1) == dict;
        let props_ok = props < 225 && props % 9 + (props / 9) % 5 <= 4;
        if !props_ok || !dict_ok || (size != u64::MAX && size >= 1 << 38) {
            return refused(pos == 0);
        }
        if rest.len() < 14 {
            return Lzma::Refused;
        }
        // the range coder's first byte must be 0
        if rest[13] != 0 {
            return refused(pos == 0);
        }
        if size != 0 {
            // a real LZMA stream would be decoded here; the port assumes the decode fails, which
            // it does for what a tar header holds (`DIV-TAR-SUBSET`)
            return refused(pos == 0);
        }
        if rest.len() < 18 {
            return Lzma::Refused;
        }
        pos += 18;
    }
}

/// Open `raw` as the `r:*` search does. `Err` is what `tarfile.open` raises.
fn open_archive(raw_bytes: &[u8]) -> Result<TarFile<'_>, WorkflowError> {
    let mut lines = Vec::new();
    // gzip
    let gz = GzipFile::new(Cursor::new(raw_bytes));
    match taropen(File::Gz(Box::new(gz))) {
        Ok(tf) => return Ok(tf),
        Err(TarOpen::Failed(m)) => lines.push(method_line("gz", &m)),
        Err(TarOpen::Raise(e)) => {
            if e.class() == "BadGzipFile" {
                lines.push(method_line("gz", "not a gzip file"));
            } else {
                return Err(e);
            }
        }
    }
    // bzip2, lzma, zstd: a stream with their magic is not read; anything else fails at the first read
    if raw_bytes.starts_with(b"BZh") {
        return Err(unsupported("a bz2 archive"));
    }
    lines.push(method_line("bz2", "not a bzip2 file"));
    match lzma_probe(raw_bytes) {
        Lzma::Unsupported => return Err(unsupported("a xz archive")),
        Lzma::Empty => lines.push(method_line("xz", "empty file")),
        Lzma::Refused => lines.push(method_line("xz", "not an lzma file")),
    }
    if raw_bytes.starts_with(b"\x28\xb5\x2f\xfd") {
        return Err(unsupported("a zst archive"));
    }
    lines.push(method_line("zst", "not a zstd file"));
    // plain tar
    match taropen(File::Plain {
        data: raw_bytes,
        pos: 0,
    }) {
        Ok(tf) => Ok(tf),
        Err(TarOpen::Failed(m)) => {
            lines.push(method_line("tar", &m));
            Err(open_failure(&lines))
        }
        Err(TarOpen::Raise(e)) => Err(e),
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

/// `os.makedirs(name, exist_ok=True)`: the head is made first and its `FileExistsError` is
/// swallowed, only the last `mkdir`'s error counts.
fn makedirs(name: &[u8]) -> Result<(), WorkflowError> {
    let (mut head, mut tail) = split(name);
    if tail.is_empty() {
        (head, tail) = split(&head);
    }
    if !head.is_empty() && !tail.is_empty() && !path_of(&head).exists() {
        match makedirs(&head) {
            Err(e) if e.class() != "FileExistsError" => return Err(e),
            _ => {}
        }
        if tail == b"." {
            return Ok(());
        }
    }
    let p = path_of(name);
    match fs::create_dir(&p) {
        Ok(()) => Ok(()),
        Err(e) => {
            if p.is_dir() {
                Ok(())
            } else {
                Err(os_error(&e, name))
            }
        }
    }
}

/// Python raises `RecursionError` when the fallback recursion passes its recursion limit: at the
/// default limit a finite chain of link members succeeds up to about 496 levels (two frames per
/// level). The port stops at 200 nested extractions with the same class and text, so a finite
/// chain of 201 to about 496 links succeeds in Python and raises here (`DIV-TAR-SUBSET`); `tar
/// -czf` never writes such chains.
const MAX_DEPTH: usize = 200;

struct Extraction<'a> {
    tf: TarFile<'a>,
    dest: Vec<u8>,
    depth: usize,
}

/// What a link member's extraction came to.
enum Linked {
    /// The link or the copy that replaced it is in place.
    Done,
    /// An `ExtractError` that `errorlevel` 1 does not raise: the member is skipped, with the
    /// attribute pass of every member that was extracting it.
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
        self.extract_member(m, f, &target, true).map(|_| ())
    }

    /// `TarFile._extract_member` (the attributes are set): `direct` is whether the member has a
    /// `_link_target` (only a member `extractall` filtered itself has one).
    fn extract_member(
        &mut self,
        m: &Member,
        f: &Filtered,
        target: &[u8],
        direct: bool,
    ) -> Result<Linked, WorkflowError> {
        self.depth += 1;
        let r = if self.depth > MAX_DEPTH {
            Err(WorkflowError::builtin(
                "RecursionError",
                "maximum recursion depth exceeded",
            ))
        } else {
            self.extract_member_inner(m, f, target, direct)
        };
        self.depth -= 1;
        r
    }

    fn extract_member_inner(
        &mut self,
        m: &Member,
        f: &Filtered,
        target: &[u8],
        direct: bool,
    ) -> Result<Linked, WorkflowError> {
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
                return Ok(Linked::Skipped);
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
        Ok(Linked::Done)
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
        self.tf
            .file
            .seek(m.offset_data as u64)
            .map_err(|f| raw(&f))?;
        // `copyfileobj(source, target, size, ReadError, 16 KiB)`
        let mut left = usize::try_from(m.size).unwrap_or(usize::MAX);
        while left > 0 {
            let want = left.min(16 * 1024);
            let chunk = self.tf.file.read(want).map_err(|f| raw(&f))?;
            if chunk.len() < want {
                return Err(read_error("unexpected end of data"));
            }
            file.write_all(&chunk).map_err(|e| os_error(&e, target))?;
            left -= want;
        }
        Ok(())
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
        self.extract_member(&unfiltered, &filtered, target, false)
    }
}

/// `tarfile.open(archive)` then `extractall(dest, filter="data")`.
pub fn extract_data(archive: &Path, dest: &Path) -> Result<(), WorkflowError> {
    let bytes = read_bytes(archive).map_err(|f| f.exception(archive))?;
    let tf = open_archive(&bytes)?;
    let mut ex = Extraction {
        tf,
        dest: dest.as_os_str().as_bytes().to_vec(),
        depth: 0,
    };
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
        assert_eq!(number(b"0000644"), Some(0o644));
        assert_eq!(number(b" 17 "), Some(0o17));
        assert_eq!(number(b""), Some(0));
        assert_eq!(number(b"0o17"), Some(0o17));
        assert_eq!(number(b"0o_644"), Some(0o644));
        assert_eq!(number(b"0o__644"), None);
        assert_eq!(number(b"1_7"), Some(0o17));
        assert_eq!(number(b"18"), None);
        assert_eq!(number(b"1__7"), None);
        assert_eq!(number(b"-7"), Some(-7));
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

    fn header(name: &[u8], typ: u8, size: usize, mode: u32, link: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name);
        h[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].copy_from_slice(b"        ");
        h[156] = typ;
        h[157..157 + link.len()].copy_from_slice(link);
        h[257..265].copy_from_slice(b"ustar\x0000");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h
    }

    fn body(data: &[u8]) -> Vec<u8> {
        let mut v = data.to_vec();
        v.resize(data.len().div_ceil(512) * 512, 0);
        v
    }

    fn tar(members: &[(Vec<u8>, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (h, data) in members {
            out.extend_from_slice(h);
            out.extend(body(data));
        }
        out.extend(vec![0u8; 1024]);
        out
    }

    /// A gzip file of `raw` as stored deflate blocks.
    fn gz(raw: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        let mut chunks = raw.chunks(60000).peekable();
        if raw.is_empty() {
            out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
        }
        while let Some(c) = chunks.next() {
            out.push(u8::from(chunks.peek().is_none()));
            out.extend_from_slice(&(c.len() as u16).to_le_bytes());
            out.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
            out.extend_from_slice(c);
        }
        out.extend_from_slice(&crate::pyfmt::gzip::crc32(raw, 0).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out
    }

    fn scratch(tag: &str) -> crate::testdir::TestDir {
        crate::testdir::TestDir::new(&format!("tar-{tag}"))
    }

    fn extract(tag: &str, archive: &[u8]) -> (crate::testdir::TestDir, Result<(), WorkflowError>) {
        let d = scratch(tag);
        fs::write(d.join("a.tgz"), archive).unwrap();
        fs::create_dir(d.join("out")).unwrap();
        let r = extract_data(&d.join("a.tgz"), &d.join("out"));
        (d, r)
    }

    #[test]
    fn extracts_files_with_the_data_filter_modes() {
        let raw = tar(&[
            (header(b"current", b'5', 0, 0o700, b""), b""),
            (header(b"current/a.txt", b'0', 3, 0o644, b""), b"abc"),
            (header(b"current/x.sh", b'0', 1, 0o4755, b""), b"x"),
            (header(b"current/ro", b'0', 1, 0o000, b""), b"r"),
        ]);
        let (d, r) = extract("modes", &gz(&raw));
        r.unwrap();
        let mode = |p: &str| {
            fs::metadata(d.join("out").join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        };
        assert_eq!(fs::read(d.join("out/current/a.txt")).unwrap(), b"abc");
        assert_eq!(mode("current/a.txt"), 0o644);
        assert_eq!(mode("current/x.sh"), 0o755);
        assert_eq!(mode("current/ro"), 0o600);
    }

    #[test]
    fn plain_tar_is_opened_by_the_last_method() {
        let raw = tar(&[(header(b"current/a", b'0', 1, 0o644, b""), b"z")]);
        let (d, r) = extract("plain", &raw);
        r.unwrap();
        assert_eq!(fs::read(d.join("out/current/a")).unwrap(), b"z");
    }

    #[test]
    fn a_name_that_leaves_the_destination_is_refused_with_the_resolved_path() {
        let raw = tar(&[(header(b"../x", b'0', 1, 0o644, b""), b"z")]);
        let (d, r) = extract("escape", &raw);
        let e = r.unwrap_err();
        assert_eq!(e.class(), "OutsideDestinationError");
        let shown = d.join("x").display().to_string();
        assert_eq!(
            e.message(),
            format!("'../x' would be extracted to '{shown}', which is outside the destination")
        );
    }

    #[test]
    fn special_files_absolute_links_and_escaping_links_are_refused() {
        let cases: [(u8, &[u8], &str, &str); 3] = [
            (b'6', b"", "SpecialFileError", "'p' is a special file"),
            (
                b'2',
                b"/etc/passwd",
                "AbsoluteLinkError",
                "'p' is a link to an absolute path",
            ),
            (
                b'1',
                b"/etc/passwd",
                "AbsoluteLinkError",
                "'p' is a link to an absolute path",
            ),
        ];
        for (typ, link, class, text) in cases {
            let raw = tar(&[(header(b"p", typ, 0, 0o644, link), b"")]);
            let (_, r) = extract("refused", &raw);
            let e = r.unwrap_err();
            assert_eq!((e.class(), e.message()), (class, text));
        }
        let raw = tar(&[(header(b"d/l", b'2', 0, 0o644, b"../../x"), b"")]);
        let (_, r) = extract("linkout", &raw);
        assert_eq!(r.unwrap_err().class(), "LinkOutsideDestinationError");
    }

    #[test]
    fn a_gnu_long_name_and_a_pax_path_name_the_next_member() {
        let long = "current/".to_owned() + &"n".repeat(120);
        let mut raw = Vec::new();
        raw.extend(header(b"././@LongLink", b'L', long.len() + 1, 0o644, b""));
        raw.extend(body(format!("{long}\0").as_bytes()));
        raw.extend(header(b"short", b'0', 1, 0o644, b""));
        raw.extend(body(b"L"));
        let rec = b"20 path=current/pax\n";
        raw.extend(header(b"PaxHeader", b'x', rec.len(), 0o644, b""));
        raw.extend(body(rec));
        raw.extend(header(b"shorter", b'0', 1, 0o644, b""));
        raw.extend(body(b"P"));
        raw.extend(vec![0u8; 1024]);
        let (d, r) = extract("names", &raw);
        r.unwrap();
        assert_eq!(fs::read(d.join("out").join(&long)).unwrap(), b"L");
        assert_eq!(fs::read(d.join("out/current/pax")).unwrap(), b"P");
    }

    #[test]
    fn a_hard_link_to_an_extracted_file_shares_it_and_its_mode() {
        let raw = tar(&[
            (header(b"current/a", b'0', 1, 0o644, b""), b"z"),
            (header(b"current/h", b'1', 0, 0o755, b"current/a"), b""),
        ]);
        let (d, r) = extract("hard", &raw);
        r.unwrap();
        let m = fs::metadata(d.join("out/current/a")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read(d.join("out/current/h")).unwrap(), b"z");
        let e = {
            let raw = tar(&[(header(b"h", b'1', 0, 0o644, b"ghost"), b"")]);
            extract("hard2", &raw).1.unwrap_err()
        };
        assert_eq!(
            (e.class(), e.message()),
            ("KeyError", "\"linkname 'ghost' not found\"")
        );
    }

    #[test]
    fn header_damage_is_an_error_first_and_a_silent_end_later() {
        let raw = tar(&[(header(b"current/a", b'0', 1, 0o644, b""), b"z")]);
        let mut first = raw.clone();
        first[148..156].copy_from_slice(b"0000000\0");
        let e = extract("badfirst", &first).1.unwrap_err();
        assert_eq!(e.class(), "ReadError");
        assert!(e.message().starts_with(
            "file could not be opened successfully:\n- method gz: ReadError('not a gzip file')\n- method bz2:"
        ));
        assert!(e
            .message()
            .ends_with("- method tar: ReadError('bad checksum')"));
        let mut later = raw.clone();
        later[1024 + 148..1024 + 156].copy_from_slice(b"0000000\0");
        let (d, r) = extract("badlater", &later);
        r.unwrap();
        assert!(d.join("out/current/a").exists());
        let (_, r) = extract("short", &raw[..700]);
        assert_eq!(r.unwrap_err().message(), "unexpected end of data");
        let (_, r) = extract("empty", b"");
        assert!(r
            .unwrap_err()
            .message()
            .contains("- method tar: ReadError('empty file')"));
    }

    fn pax_record(key: &str, value: &str) -> Vec<u8> {
        let body = format!(" {key}={value}\n");
        let mut n = body.len();
        while n.to_string().len() + body.len() != n {
            n = n.to_string().len() + body.len();
        }
        format!("{n}{body}").into_bytes()
    }

    #[test]
    fn a_pax_size_of_any_length_ends_the_archive_like_a_huge_number() {
        for size in [
            "9".repeat(41),
            "9".repeat(2000),
            i128::MAX.to_string(),
            "170141183460469231731687303715884105728".to_owned(),
        ] {
            let rec = pax_record("size", &size);
            let mut raw = Vec::new();
            raw.extend(header(b"PaxHeader", b'x', rec.len(), 0o644, b""));
            raw.extend(body(&rec));
            raw.extend(header(b"current/a", b'0', 0, 0o644, b""));
            raw.extend(vec![0u8; 2048]);
            let (_, r) = extract("paxhuge", &raw);
            assert_eq!(r.unwrap_err().message(), "unexpected end of data", "{size}");
        }
    }

    #[test]
    fn a_link_member_that_extracts_itself_is_a_recursion_error_not_an_abort() {
        let raw = tar(&[
            (header(b"s", b'5', 0, 0o755, b""), b""),
            (header(b"s", b'2', 0, 0o777, b"s"), b""),
        ]);
        let (_, r) = extract("recursion", &raw);
        let e = r.unwrap_err();
        assert_eq!(
            (e.class(), e.message()),
            ("RecursionError", "maximum recursion depth exceeded")
        );
    }

    #[test]
    fn a_trailing_slash_after_a_file_is_not_a_directory() {
        let raw = tar(&[
            (header(b"d", b'0', 1, 0o644, b""), b"x"),
            (header(b"d/", b'0', 1, 0o644, b""), b"y"),
        ]);
        let (d, r) = extract("trailslash", &raw);
        let e = r.unwrap_err();
        assert_eq!(e.class(), "NotADirectoryError");
        assert!(e
            .message()
            .ends_with(&format!("'{}'", d.join("out/d").display())));
    }

    /// The peak (`VmHWM`) is per process, and the other tests of this binary
    /// run in parallel threads, so the extraction runs alone in a child: the
    /// test binary run again on just `peak_of_a_stream_child`.
    #[test]
    fn a_stream_is_read_as_far_as_the_reader_goes_and_no_further() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "pyfmt::tarfile::tests::peak_of_a_stream_child",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("WORKFLOW_CORE_TARFILE_PEAK_CHILD", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "child failed: {stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // the child must really have run, not been filtered out
        assert!(
            stdout.contains("peak-child-ran"),
            "child did not run: {stdout}"
        );
    }

    #[test]
    fn peak_of_a_stream_child() {
        if std::env::var_os("WORKFLOW_CORE_TARFILE_PEAK_CHILD").is_none() {
            return;
        }
        // 150 MB of zeros after the end-of-archive blocks, in a 146 KB file
        let case = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../parity/cases/fp-man-archived-rv-bomb-trailing-zeros/input/arc.tar.gz");
        let d = scratch("bomb");
        fs::create_dir(d.join("out")).unwrap();
        extract_data(&case, &d.join("out")).unwrap();
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let hwm_kb: u64 = status
            .lines()
            .find_map(|l| l.strip_prefix("VmHWM:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap();
        println!("peak-child-ran {hwm_kb} kB");
        assert!(hwm_kb < 100_000, "peak {hwm_kb} kB");
    }

    #[test]
    fn compressed_formats_the_port_does_not_read_are_named() {
        let (_, r) = extract("bz2", b"BZh9 not really");
        let e = r.unwrap_err();
        assert_eq!(e.class(), "ReadError");
        assert!(e
            .message()
            .starts_with("workflow-core: a bz2 archive is not supported"));
    }

    #[test]
    fn a_legacy_lzma_header_that_a_tar_name_makes_is_a_run_of_empty_streams() {
        // `d` then zeros: properties, dictionary 0, size 0, then 18-byte empty streams until a header
        // that is not valid ends them
        let mut raw = vec![0u8; 100];
        raw[0] = b'd';
        raw.extend_from_slice(b"0000644\0");
        raw.extend(vec![0u8; 404]);
        assert!(matches!(lzma_probe(&raw), Lzma::Empty));
        let mut two = raw.clone();
        two[..2].copy_from_slice(b"dd");
        assert!(matches!(lzma_probe(&two), Lzma::Refused));
        assert!(matches!(lzma_probe(b"short"), Lzma::Refused));
    }

    #[test]
    fn inside_is_component_wise() {
        assert!(inside(b"/t/x", b"/t"));
        assert!(inside(b"/t", b"/t"));
        assert!(!inside(b"/tx", b"/t"));
        assert!(inside(b"/a", b"/"));
    }
}
