//! `gzip.GzipFile(path, "rb")` of CPython 3.14: `_GzipReader` under an `io.BufferedReader`.
//!
//! How much each layer asks of the one below decides how much a reader gets before a damaged
//! place stops it, so the sizes of the reads are Python's. The file is read in pieces and nothing
//! is decompressed before it is asked for.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use workflow_core::pyfmt::py_repr_bytes;

use crate::inflate::{Inflate, Stop};

/// `gzip.READ_BUFFER_SIZE` and `io.DEFAULT_BUFFER_SIZE`.
const BUFFER: usize = 128 * 1024;

/// The exception that a read raises.
#[derive(Debug)]
pub(crate) enum GzipError {
    /// `gzip.BadGzipFile`, an `OSError`.
    BadFile(String),
    /// `EOFError`
    Eof,
    /// `zlib.error`, with zlib's own text.
    Zlib(&'static str),
    Os(io::Error),
}

const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = value >> 1 ^ if value & 1 == 1 { 0xedb8_8320 } else { 0 };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// `zlib.crc32(data, crc)`
fn crc32(data: &[u8], crc: u32) -> u32 {
    !data.iter().fold(!crc, |crc, byte| {
        crc >> 8 ^ CRC[usize::from(crc as u8 ^ byte)]
    })
}

/// `_GzipReader`
struct Reader {
    file: File,
    /// Bytes of the file that are read but not used, from `at` on.
    input: Vec<u8>,
    at: usize,
    /// The decompressor may use `input[..given]`.
    given: usize,
    /// `None` before a member's header.
    member: Option<Inflate>,
    ended: bool,
    crc: u32,
    /// The bytes of this member, and of all.
    size: u64,
    position: u64,
}

impl Reader {
    /// Reads until `count` unused bytes are at hand or the file ends; returns how many are.
    /// It reads ahead, since a name or the zeros behind a member are taken byte by byte.
    fn fill(&mut self, count: usize) -> Result<usize, GzipError> {
        let unused = self.input.len() - self.at;
        if unused < count {
            self.input.drain(..self.at);
            self.at = 0;
            let missing = (count - unused).max(BUFFER);
            let mut file = (&self.file).take(missing as u64);
            file.read_to_end(&mut self.input).map_err(GzipError::Os)?;
        }
        Ok(count.min(self.input.len() - self.at))
    }

    /// `_read_exact`
    fn exact<const N: usize>(&mut self) -> Result<[u8; N], GzipError> {
        if self.fill(N)? < N {
            return Err(GzipError::Eof);
        }
        let bytes = std::array::from_fn(|index| self.input[self.at + index]);
        self.at += N;
        Ok(bytes)
    }

    /// `file.read(1)`
    fn byte(&mut self) -> Result<Option<u8>, GzipError> {
        if self.fill(1)? == 0 {
            return Ok(None);
        }
        self.at += 1;
        Ok(Some(self.input[self.at - 1]))
    }

    /// `_read_gzip_header`: false at the end of the file.
    fn header(&mut self) -> Result<bool, GzipError> {
        let found = self.fill(2)?;
        let magic = &self.input[self.at..self.at + found];
        if magic.is_empty() {
            return Ok(false);
        }
        if magic != b"\x1f\x8b" {
            let shown = py_repr_bytes(magic);
            return Err(GzipError::BadFile(format!("Not a gzipped file ({shown})")));
        }
        self.at += found;
        let [method, flags, ..] = self.exact::<8>()?;
        if method != 8 {
            return Err(GzipError::BadFile("Unknown compression method".to_owned()));
        }
        if flags & 4 != 0 {
            for _ in 0..u16::from_le_bytes(self.exact()?) {
                self.exact::<1>()?;
            }
        }
        for flag in [8, 16] {
            // A name or comment without an end is no error here.
            while flags & flag != 0 && self.byte()?.is_some_and(|byte| byte != 0) {}
        }
        if flags & 2 != 0 {
            self.exact::<2>()?;
        }
        Ok(true)
    }

    /// `_read_eof`: the checksum, the length and the zeros that may follow.
    fn trailer(&mut self) -> Result<(), GzipError> {
        let crc = u32::from_le_bytes(self.exact()?);
        // Python reads all eight bytes before it compares any.
        let size = u32::from_le_bytes(self.exact()?);
        if crc != self.crc {
            let text = format!("CRC check failed {crc:#x} != {:#x}", self.crc);
            return Err(GzipError::BadFile(text));
        }
        if size != self.size as u32 {
            let text = "Incorrect length of data produced";
            return Err(GzipError::BadFile(text.to_owned()));
        }
        while let Some(byte) = self.byte()? {
            if byte != 0 {
                self.at -= 1;
                break;
            }
        }
        Ok(())
    }

    /// `read(size)`: at least one byte, or none at the end.
    fn read(&mut self, size: usize) -> Result<Vec<u8>, GzipError> {
        let mut out = Vec::new();
        while out.is_empty() {
            if self.ended {
                self.trailer()?;
                self.ended = false;
                self.member = None;
            }
            if self.member.is_none() {
                (self.crc, self.size) = (0, 0);
                if !self.header()? {
                    return Ok(out);
                }
                self.member = Some(Inflate::new());
                self.given = self.at;
            }
            let mut fed = 0;
            if self.at == self.given {
                fed = self.fill(BUFFER)?;
                self.given = self.at + fed;
            }
            let member = self.member.as_mut().expect("a member is open");
            let input = &self.input[..self.given];
            let stop = member.run(input, &mut self.at, size, &mut out);
            self.ended = stop.map_err(GzipError::Zlib)? == Stop::End;
            if out.is_empty() && fed == 0 {
                return Err(GzipError::Eof);
            }
        }
        self.crc = crc32(&out, self.crc);
        self.size += out.len() as u64;
        self.position += out.len() as u64;
        Ok(out)
    }

    /// `DecompressReader.seek`: a position before this one is reached from the start again.
    fn seek(&mut self, target: i64) -> Result<(), GzipError> {
        if target < self.position as i64 {
            self.file.seek(SeekFrom::Start(0)).map_err(GzipError::Os)?;
            self.input.clear();
            (self.at, self.given, self.position) = (0, 0, 0);
            (self.member, self.ended) = (None, false);
        }
        while (self.position as i64) < target {
            let left = target - self.position as i64;
            if self.read(left.min(BUFFER as i64) as usize)?.is_empty() {
                break;
            }
        }
        Ok(())
    }
}

/// `io.BufferedReader(_GzipReader(file))`
pub(crate) struct GzipFile {
    raw: Reader,
    /// The buffer, and the position in it.
    buffer: Vec<u8>,
    at: usize,
    /// How often a seek started again from the beginning of the file.
    pub(crate) rewinds: usize,
}

impl GzipFile {
    pub(crate) fn new(file: File) -> Self {
        GzipFile {
            raw: Reader {
                file,
                input: Vec::new(),
                at: 0,
                given: 0,
                member: None,
                ended: false,
                crc: 0,
                size: 0,
                position: 0,
            },
            buffer: Vec::new(),
            at: 0,
            rewinds: 0,
        }
    }

    pub(crate) fn tell(&self) -> i64 {
        self.raw.position as i64 - (self.buffer.len() - self.at) as i64
    }

    /// `read(count)`: fewer bytes only at the end. Memory grows with the bytes that are there.
    pub(crate) fn read(&mut self, count: usize) -> Result<Vec<u8>, GzipError> {
        let buffered = count.min(self.buffer.len() - self.at);
        let mut out = self.buffer[self.at..self.at + buffered].to_vec();
        self.at += buffered;
        if out.len() == count {
            return Ok(out);
        }
        self.buffer.clear();
        self.at = 0;
        // Whole blocks go past the buffer.
        while count - out.len() >= BUFFER {
            let whole = (count - out.len()) / BUFFER * BUFFER;
            let read = self.raw.read(whole)?;
            if read.is_empty() {
                return Ok(out);
            }
            out.extend(read);
        }
        while out.len() < count {
            let read = self.raw.read(BUFFER - self.buffer.len())?;
            if read.is_empty() {
                break;
            }
            let used = read.len().min(count - out.len());
            out.extend(&read[..used]);
            self.buffer.extend(read);
            self.at += used;
        }
        Ok(out)
    }

    /// `seek(target)`
    pub(crate) fn seek(&mut self, target: i64) -> Result<(), GzipError> {
        let offset = target.saturating_sub(self.tell());
        let ahead = (self.buffer.len() - self.at) as i64;
        if ahead > 0 && (-(self.at as i64)..=ahead).contains(&offset) {
            self.at = (self.at as i64 + offset) as usize;
            return Ok(());
        }
        self.buffer.clear();
        self.at = 0;
        self.rewinds += usize::from(target < self.raw.position as i64);
        self.raw.seek(target)
    }
}
