//! `tarfile.open(path, mode="r:gz")` of CPython 3.14.10, as far as iterating over the members and
//! `extractfile(member).read()` go.
//!
//! Names stay bytes: `surrogateescape` maps every byte string to one `str` and back. Of the
//! extended headers only the keywords that change a member's name, size or sparse map are kept;
//! Python cannot fail on the others.

use std::fs::File;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{py_int_from_str, refuse_nul_path};
use workflow_core::pyfmt::os::{errno_error, oserror_text, str_units};
use workflow_core::pyfmt::{py_repr_bytes, py_repr_code_points, py_strip};

use crate::gzip::{GzipError, GzipFile};

const BLOCK: usize = 512;
/// `_EXTHEADER_READ_CHUNK`
const CHUNK: usize = 1024 * 1024;

/// What an archive may make the reader keep besides the contents of its files: extended headers,
/// names, `BLOCK` for each member and `NUMBER` for each number of a sparse map. Python has no such limit (DIV-ARCHIVE-LIMITS), and a
/// release needs a hundredth of it.
const MAX_HELD: usize = 16 * 1024 * 1024;
const NUMBER: usize = 32;
/// Extended headers in a row. Python stops a little later, at its recursion limit.
const MAX_CHAIN: usize = 300;
/// Times that a sparse map may make the reader start from the beginning of the archive again.
const MAX_REWINDS: usize = 100;

const REGULAR: &[u8] = b"0\x007S";
const SUPPORTED: &[u8] = b"0\x001256734LKS";
const DIRECTORY: u8 = b'5';

/// The keywords that matter here.
const KEYWORDS: [&str; 8] = [
    "path",
    "size",
    "GNU.sparse.name",
    "GNU.sparse.size",
    "GNU.sparse.realsize",
    "GNU.sparse.map",
    "GNU.sparse.major",
    "GNU.sparse.minor",
];

/// The exception that reading the archive raises.
#[derive(Debug)]
pub(crate) enum TarFault {
    /// A `tarfile.TarError`, an `EOFError` or a `zlib.error`: its text.
    Unreadable(String),
    /// An `OSError`: its text.
    Os(String),
    Python(WorkflowError),
}

impl From<GzipError> for TarFault {
    fn from(error: GzipError) -> Self {
        match error {
            GzipError::BadFile(text) => TarFault::Os(text),
            GzipError::Eof => TarFault::Unreadable(
                "Compressed file ended before the end-of-stream marker was reached".to_owned(),
            ),
            GzipError::Zlib(text) => {
                TarFault::Unreadable(format!("Error -3 while decompressing data: {text}"))
            }
            GzipError::Os(error) => TarFault::Os(oserror_text(&error, None, None)),
        }
    }
}

fn unreadable(text: &str) -> TarFault {
    TarFault::Unreadable(text.to_owned())
}

fn python(class: &'static str, text: impl Into<String>) -> TarFault {
    TarFault::Python(WorkflowError::builtin(class, text))
}

/// Why there is no member: a `tarfile.HeaderError`, or something else.
enum NoMember {
    Empty,
    Truncated,
    EndOfFile,
    Invalid(&'static str),
    Subsequent(&'static str),
    Fault(TarFault),
}

impl NoMember {
    /// What the header before a bad one makes of it.
    fn subsequent(self) -> Self {
        NoMember::Subsequent(match self {
            NoMember::Empty => "empty header",
            NoMember::Truncated => "truncated header",
            NoMember::EndOfFile => "end of file header",
            NoMember::Invalid(text) | NoMember::Subsequent(text) => text,
            NoMember::Fault(_) => return self,
        })
    }
}

impl From<TarFault> for NoMember {
    fn from(fault: TarFault) -> Self {
        NoMember::Fault(fault)
    }
}

impl From<GzipError> for NoMember {
    /// Inside `TarFile.next()`, which gives a `zlib.error` another text.
    fn from(error: GzipError) -> Self {
        let zlib = matches!(error, GzipError::Zlib(_));
        NoMember::Fault(match error.into() {
            TarFault::Unreadable(text) if zlib => {
                TarFault::Unreadable(format!("zlib error: {text}"))
            }
            fault => fault,
        })
    }
}

const INVALID: NoMember = NoMember::Invalid("invalid header");

/// `tarfile.TarInfo`
#[derive(Debug)]
pub(crate) struct Member {
    pub(crate) name: Vec<u8>,
    pub(crate) mode: i128,
    pub(crate) size: i128,
    /// The type flag.
    pub(crate) kind: u8,
    offset: i64,
    data: i64,
    sparse: Option<Vec<(i128, i128)>>,
}

impl Member {
    pub(crate) fn is_dir(&self) -> bool {
        self.kind == DIRECTORY
    }

    /// Whether blocks with contents follow the header.
    fn has_data(&self) -> bool {
        REGULAR.contains(&self.kind) || !SUPPORTED.contains(&self.kind)
    }

    /// `_apply_pax_info`
    fn apply(&mut self, headers: &Headers) -> Result<(), WorkflowError> {
        for (keyword, value) in headers {
            match *keyword {
                "path" => self.name = without_slashes(value).to_vec(),
                "size" => self.size = int(value).unwrap_or(0),
                "GNU.sparse.name" => self.name.clone_from(value),
                "GNU.sparse.size" | "GNU.sparse.realsize" => self.size = int(value)?,
                _ => {}
            }
        }
        Ok(())
    }
}

/// A `pax_headers` dict, in its order.
type Headers = Vec<(&'static str, Vec<u8>)>;

fn value_of<'a>(headers: &'a Headers, keyword: &str) -> Option<&'a [u8]> {
    let found = headers.iter().find(|(known, _)| *known == keyword);
    found.map(|(_, value)| value.as_slice())
}

fn set(headers: &mut Headers, keyword: &'static str, value: &[u8]) {
    match headers.iter_mut().find(|(known, _)| *known == keyword) {
        Some((_, old)) => *old = value.to_vec(),
        None => headers.push((keyword, value.to_vec())),
    }
}

/// `name.rstrip("/")`
fn without_slashes(name: &[u8]) -> &[u8] {
    let end = name.iter().rposition(|byte| *byte != b'/');
    &name[..end.map_or(0, |last| last + 1)]
}

/// `nts`: up to the first NUL.
fn until_nul(field: &[u8]) -> &[u8] {
    field.split(|byte| *byte == 0).next().unwrap_or_default()
}

/// `int(value)` of a decoded header value. What does not fit is far beyond every limit that it is
/// compared with, so the largest number stands for it.
fn int(value: &[u8]) -> Result<i128, WorkflowError> {
    let Ok(text) = std::str::from_utf8(value) else {
        let shown = py_repr_code_points(&str_units(value));
        return Err(invalid_literal(&shown));
    };
    let number = py_int_from_str(text)?;
    let size = number.digits.parse().unwrap_or(i128::MAX);
    Ok(if number.neg { -size } else { size })
}

/// `int(value)` of bytes, which shows them as bytes.
fn int_of_bytes(value: &[u8]) -> Result<i128, WorkflowError> {
    let wrong = || invalid_literal(&py_repr_bytes(&value[..value.len().min(200)]));
    if !value.is_ascii() {
        return Err(wrong());
    }
    int(value).map_err(
        |error| match error.message().starts_with("invalid literal") {
            true => wrong(),
            false => error,
        },
    )
}

fn invalid_literal(shown: &str) -> WorkflowError {
    let shown: String = shown.chars().take(200).collect();
    let text = format!("invalid literal for int() with base 10: {shown}");
    WorkflowError::builtin("ValueError", text)
}

/// `nti`: a number field, in octal digits or in base 256.
fn number(field: &[u8]) -> Result<i128, NoMember> {
    let Some((&first, rest)) = field.split_first() else {
        return Err(index_error().into());
    };
    if matches!(first, 0o200 | 0o377) {
        let value = rest.iter().fold(0, |n, byte| n << 8 | i128::from(*byte));
        let negative = first == 0o377;
        return Ok(value - if negative { 1 << (8 * rest.len()) } else { 0 });
    }
    let text = std::str::from_utf8(until_nul(field)).ok();
    text.filter(|text| text.is_ascii())
        .and_then(octal)
        .ok_or(INVALID)
}

/// `int(text.strip() or "0", 8)`
fn octal(text: &str) -> Option<i128> {
    let text = py_strip(text);
    if text.is_empty() {
        return Some(0);
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let prefixed = ["0o", "0O"].iter().find_map(|p| digits.strip_prefix(p));
    let digits = prefixed.map_or(digits, |rest| rest.strip_prefix('_').unwrap_or(rest));
    let mut value = 0;
    // Underscores may stand between two digits only.
    for group in digits.split('_') {
        if group.is_empty() || !group.bytes().all(|byte| matches!(byte, b'0'..=b'7')) {
            return None;
        }
        let add = |value, byte| value << 3 | i128::from(byte - b'0');
        value = group.bytes().fold(value, add);
    }
    Some(if text.starts_with('-') { -value } else { value })
}

fn index_error() -> TarFault {
    python("IndexError", "index out of range")
}

/// `_block`: `count` rounded up to whole blocks.
fn blocks(count: i128) -> Result<i128, NoMember> {
    if count < 0 {
        return Err(NoMember::Invalid("invalid offset"));
    }
    Ok(count.saturating_add(BLOCK as i128 - 1) / BLOCK as i128 * BLOCK as i128)
}

/// A header that says something about the member behind it.
struct Extended {
    offset: i64,
    what: Extension,
}

enum Extension {
    Name(Vec<u8>),
    Link,
    Pax {
        /// `None` for a global header, whose dict is the archive's own.
        headers: Option<Headers>,
        /// The sparse map of format 0.0; `None` when a number in it is wrong.
        sparse: Option<Vec<(i128, i128)>>,
    },
}

pub(crate) struct TarFile {
    file: GzipFile,
    /// Where the next header starts.
    offset: i128,
    global: Headers,
    held: usize,
    /// The first member is read when the archive is opened.
    first: Option<Member>,
    ended: bool,
}

impl TarFile {
    pub(crate) fn open(path: &Path) -> Result<Self, TarFault> {
        refuse_nul_path(path, None).map_err(TarFault::Python)?;
        let file = File::open(path).and_then(|file| match file.metadata()?.is_dir() {
            true => Err(errno_error(21)),
            false => Ok(file),
        });
        let file = file.map_err(|error| TarFault::Os(oserror_text(&error, Some(path), None)))?;
        TarFile::over(file)
    }

    pub(crate) fn over(file: File) -> Result<Self, TarFault> {
        let mut tar = TarFile {
            file: GzipFile::new(file),
            offset: 0,
            global: Vec::new(),
            held: 0,
            first: None,
            ended: false,
        };
        tar.first = tar.read_next().map_err(|fault| match fault {
            TarFault::Os(_) => unreadable("not a gzip file"),
            fault => fault,
        })?;
        Ok(tar)
    }

    /// The next member of the iteration.
    pub(crate) fn next(&mut self) -> Result<Option<Member>, TarFault> {
        if self.first.is_some() {
            return Ok(self.first.take());
        }
        if self.ended {
            return Ok(None);
        }
        self.read_next()
    }

    fn seek(&mut self, target: i128) -> Result<(), TarFault> {
        let Ok(target) = i64::try_from(target) else {
            let text = "cannot fit 'int' into an offset-sized integer";
            return Err(python("ValueError", text));
        };
        self.file.seek(target)?;
        if self.file.rewinds > MAX_REWINDS {
            return Err(unreadable("too many steps back in a sparse map"));
        }
        Ok(())
    }

    /// `TarFile.next()`
    fn read_next(&mut self) -> Result<Option<Member>, TarFault> {
        if self.offset != i128::from(self.file.tell()) {
            self.seek(self.offset - 1)?;
            if self.file.read(1)?.is_empty() {
                return Err(unreadable("unexpected end of data"));
            }
        }
        // A damaged header is an error at the start only; later it ends the archive.
        let text = match self.member() {
            Ok(member) => {
                self.hold(BLOCK + member.name.len())?;
                return Ok(Some(member));
            }
            Err(NoMember::Fault(fault)) => return Err(fault),
            Err(NoMember::Subsequent(text)) => text,
            Err(NoMember::Invalid(text)) if self.offset == 0 => text,
            Err(NoMember::Empty) if self.offset == 0 => "empty file",
            Err(NoMember::Truncated) if self.offset == 0 => "truncated header",
            Err(_) => {
                self.ended = true;
                return Ok(None);
            }
        };
        Err(unreadable(text))
    }

    fn hold(&mut self, bytes: usize) -> Result<(), TarFault> {
        self.held += bytes;
        if self.held > MAX_HELD {
            return Err(unreadable("too many or too large headers"));
        }
        Ok(())
    }

    /// `TarInfo._fromtarfile`, with the chain of extended headers as a loop.
    fn member(&mut self) -> Result<Member, NoMember> {
        let mut outer = Vec::new();
        let mut found = self.innermost(&mut outer);
        while let Some(extended) = outer.pop() {
            let member = found.map_err(NoMember::subsequent)?;
            found = self.patch(member, extended);
        }
        found
    }

    /// Reads up to the first header that is not an extended one.
    fn innermost(&mut self, outer: &mut Vec<Extended>) -> Result<Member, NoMember> {
        loop {
            // `frombuf(dircheck=False)` behind an extended header.
            let (member, sparse) = self.header(outer.is_empty())?;
            let what = match member.kind {
                b'L' => Extension::Name(until_nul(&self.extended(member.size)?).to_vec()),
                b'K' => {
                    self.extended(member.size)?;
                    Extension::Link
                }
                b'x' | b'g' | b'X' => self.pax(&member)?,
                b'S' => return self.old_sparse(member, sparse),
                _ => return self.builtin(member),
            };
            let offset = member.offset;
            outer.push(Extended { offset, what });
            if outer.len() > MAX_CHAIN {
                return Err(unreadable("too many extended headers in a row").into());
            }
        }
    }

    /// `TarInfo._frombuf`; for an old GNU sparse member also whether its map goes on, and its size.
    fn header(&mut self, first: bool) -> Result<(Member, (bool, i128)), NoMember> {
        let buffer = self.file.read(BLOCK)?;
        if buffer.is_empty() {
            return Err(NoMember::Empty);
        }
        if buffer.len() != BLOCK {
            return Err(NoMember::Truncated);
        }
        if buffer.iter().all(|byte| *byte == 0) {
            return Err(NoMember::EndOfFile);
        }
        let checksum = number(&buffer[148..156])?;
        let summed = || buffer[..148].iter().chain(&buffer[156..]);
        let unsigned: i128 = summed().map(|byte| i128::from(*byte)).sum();
        let signed: i128 = summed().map(|byte| i128::from(*byte as i8)).sum();
        // The checksum itself counts as eight blanks.
        if checksum != unsigned + 256 && checksum != signed + 256 {
            return Err(NoMember::Invalid("bad checksum"));
        }
        for unused in [108..116, 116..124, 136..148, 329..337, 337..345] {
            number(&buffer[unused])?;
        }
        let mut name = until_nul(&buffer[..100]).to_vec();
        let mut kind = buffer[156];
        if first && kind == 0 && name.ends_with(b"/") {
            kind = DIRECTORY;
        }
        let mut sparse = (false, 0);
        if kind == b'S' {
            for field in buffer[386..482].chunks(12) {
                number(field)?;
            }
            sparse = (buffer[482] != 0, number(&buffer[483..495])?);
        }
        if kind == DIRECTORY {
            name = without_slashes(&name).to_vec();
        }
        let prefix = until_nul(&buffer[345..500]);
        if !prefix.is_empty() && !b"LKS".contains(&kind) {
            name = [prefix, b"/", &name].concat();
        }
        let member = Member {
            name,
            mode: number(&buffer[100..108])?,
            size: number(&buffer[124..136])?,
            kind,
            offset: self.file.tell() - BLOCK as i64,
            data: 0,
            sparse: None,
        };
        Ok((member, sparse))
    }

    /// The contents of an extended header (`_safe_read`).
    fn extended(&mut self, size: i128) -> Result<Vec<u8>, NoMember> {
        let mut left = blocks(size)?;
        let mut out = Vec::new();
        while left > 0 {
            let read = self.file.read(left.min(CHUNK as i128) as usize)?;
            if read.is_empty() {
                break;
            }
            self.hold(read.len())?;
            left -= read.len() as i128;
            out.extend(read);
        }
        Ok(out)
    }

    /// `_proc_builtin`
    fn builtin(&mut self, mut member: Member) -> Result<Member, NoMember> {
        member.data = self.file.tell();
        let mut offset = i128::from(member.data);
        if member.has_data() {
            offset = offset.saturating_add(blocks(member.size)?);
        }
        self.offset = offset;
        member.apply(&self.global).map_err(TarFault::Python)?;
        if member.is_dir() {
            member.name = without_slashes(&member.name).to_vec();
        }
        Ok(member)
    }

    /// `_proc_sparse`. The map is only checked: the caller takes no member of this type.
    fn old_sparse(
        &mut self,
        mut member: Member,
        (mut more, size): (bool, i128),
    ) -> Result<Member, NoMember> {
        while more {
            let buffer = self.file.read(BLOCK)?;
            for index in 0..42 {
                let start = (index * 12).min(buffer.len());
                number(&buffer[start..(start + 12).min(buffer.len())])?;
            }
            more = *buffer.get(504).ok_or_else(index_error)? != 0;
        }
        member.data = self.file.tell();
        self.offset = i128::from(member.data).saturating_add(blocks(member.size)?);
        member.size = size;
        Ok(member)
    }

    /// The first half of `_proc_pax`: the records.
    fn pax(&mut self, member: &Member) -> Result<Extension, NoMember> {
        let buffer = self.extended(member.size)?;
        let mut found = Vec::new();
        let (mut offsets, mut sizes) = (Some(Vec::new()), Some(Vec::new()));
        let mut rest = &buffer[..];
        while rest.first().is_some_and(|byte| *byte != 0) {
            // `([0-9]{1,20}) `
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if !(1..=20).contains(&digits) || rest.get(digits) != Some(&b' ') {
                return Err(INVALID);
            }
            let length = rest[..digits].iter().fold(0u128, |length, digit| {
                length * 10 + u128::from(digit - b'0')
            });
            if length < 5 || length > rest.len() as u128 {
                return Err(INVALID);
            }
            let (record, behind) = rest.split_at(length as usize);
            rest = behind;
            let Some((b'\n', record)) = record.split_last() else {
                return Err(INVALID);
            };
            let record = record.get(digits + 1..).unwrap_or_default();
            let equals = record.iter().position(|byte| *byte == b'=');
            let Some(equals) = equals.filter(|at| *at > 0) else {
                return Err(INVALID);
            };
            let (keyword, value) = (&record[..equals], &record[equals + 1..]);
            let numbers = match keyword {
                b"GNU.sparse.offset" => &mut offsets,
                b"GNU.sparse.numbytes" => &mut sizes,
                _ => {
                    let known = KEYWORDS.iter().find(|known| known.as_bytes() == keyword);
                    found.extend(known.map(|known| (*known, value)));
                    continue;
                }
            };
            match int(value) {
                Ok(number) => numbers.iter_mut().for_each(|list| list.push(number)),
                Err(_) => *numbers = None,
            }
        }
        let sparse = offsets.zip(sizes);
        let sparse = sparse.map(|(offsets, sizes)| offsets.into_iter().zip(sizes).collect());
        let mut own = None;
        if member.kind != b'g' {
            self.hold(self.global.iter().map(|(_, value)| value.len()).sum())?;
            own = Some(self.global.clone());
        }
        let headers = own.as_mut().unwrap_or(&mut self.global);
        for (keyword, value) in found {
            set(headers, keyword, value);
        }
        Ok(Extension::Pax {
            headers: own,
            sparse,
        })
    }

    /// What an extended header changes in the member behind it, once that is read.
    fn patch(&mut self, mut member: Member, extended: Extended) -> Result<Member, NoMember> {
        let (headers, sparse) = match extended.what {
            Extension::Pax { headers, sparse } => (headers, sparse),
            named => {
                member.offset = extended.offset;
                if let Extension::Name(name) = named {
                    member.name = name;
                }
                if member.is_dir() && member.name.ends_with(b"/") {
                    member.name.pop();
                }
                return Ok(member);
            }
        };
        let own = headers.is_some();
        // A global header sees what a later one has added by now.
        let headers = headers.unwrap_or_else(|| self.global.clone());
        let is = |keyword, wanted: &[u8]| value_of(&headers, keyword) == Some(wanted);
        if let Some(map) = value_of(&headers, "GNU.sparse.map") {
            let count = map.iter().filter(|byte| **byte == b',').count();
            self.hold(count * NUMBER)?;
            let numbers = map.split(|byte| *byte == b',').map(int);
            let numbers = numbers.collect::<Result<Vec<_>, _>>();
            member.sparse = Some(pairs(&numbers.map_err(TarFault::Python)?));
        } else if value_of(&headers, "GNU.sparse.size").is_some() {
            member.sparse = Some(sparse.ok_or(INVALID)?);
        } else if is("GNU.sparse.major", b"1") && is("GNU.sparse.minor", b"0") {
            member.sparse = Some(self.sparse_map()?);
            member.data = self.file.tell();
        }
        if own {
            member.apply(&headers).map_err(TarFault::Python)?;
            if let Some(size) = value_of(&headers, "size") {
                let mut offset = i128::from(member.offset) + BLOCK as i128;
                if member.has_data() {
                    offset = offset.saturating_add(blocks(int(size).unwrap_or(0))?);
                }
                self.offset = offset;
            }
            member.offset = extended.offset;
        }
        Ok(member)
    }

    /// `_proc_gnusparse_10`: the map stands before the contents, a number on each line.
    fn sparse_map(&mut self) -> Result<Vec<(i128, i128)>, NoMember> {
        let mut buffer = self.file.read(BLOCK)?;
        self.hold(buffer.len())?;
        let mut at = 0;
        let mut numbers = Vec::new();
        let mut wanted = None;
        while wanted.is_none_or(|wanted| (numbers.len() as i128) < wanted) {
            let line = |from: usize, buffer: &[u8]| buffer[from..].iter().position(|b| *b == b'\n');
            let mut end = line(at, &buffer);
            if end.is_none() && wanted.is_some() {
                let read = self.file.read(BLOCK)?;
                self.hold(read.len())?;
                buffer.extend(read);
                end = line(at, &buffer);
            }
            let Some(length) = end else {
                let text = "not enough values to unpack (expected 2, got 1)";
                return Err(python("ValueError", text).into());
            };
            let number = int_of_bytes(&buffer[at..at + length]).map_err(TarFault::Python)?;
            at += length + 1;
            match wanted {
                None => wanted = Some(number.saturating_mul(2)),
                Some(_) => {
                    self.hold(NUMBER)?;
                    numbers.push(number);
                }
            }
        }
        Ok(pairs(&numbers))
    }

    /// `extractfile(member).read()`: `_FileInFile` over the member's sparse map.
    pub(crate) fn contents(&mut self, member: &Member) -> Result<Vec<u8>, TarFault> {
        let whole = [(0, member.size)];
        // (whether it holds data, start, stop, where the data are)
        let mut map = Vec::new();
        let (mut last, mut place) = (0, i128::from(member.data));
        for &(offset, size) in member.sparse.as_deref().unwrap_or(&whole) {
            if offset > last {
                map.push((false, last, offset, 0));
            }
            last = offset.saturating_add(size);
            map.push((true, offset, last, place));
            place = place.saturating_add(size);
        }
        if last < member.size {
            map.push((false, last, member.size, 0));
        }
        let mut out = Vec::new();
        let mut segments = map.iter().cycle();
        let mut segment = segments.next();
        let mut missed = 0;
        while (out.len() as i128) < member.size {
            let position = out.len() as i128;
            let Some(&(data, start, stop, place)) = segment.filter(|_| missed <= map.len()) else {
                return Err(unreadable("a sparse map with a gap"));
            };
            if !(start <= position && position < stop) {
                segment = segments.next();
                missed += 1;
                continue;
            }
            missed = 0;
            let length = (member.size.min(stop) - position) as usize;
            if data {
                self.seek(place.saturating_add(position - start))?;
                let read = self.file.read(length)?;
                if read.len() != length {
                    return Err(unreadable("unexpected end of data"));
                }
                out.extend(read);
            } else {
                out.resize(out.len() + length, 0);
            }
        }
        Ok(out)
    }
}

/// `list(zip(numbers[::2], numbers[1::2]))`
fn pairs(numbers: &[i128]) -> Vec<(i128, i128)> {
    let pairs = numbers.as_chunks().0.iter();
    pairs.map(|[offset, size]| (*offset, *size)).collect()
}
