//! Reading a gzip file as Python's `gzip.GzipFile` does, for the one caller that needs it
//! (`tarfile.open(path)` in `compute_archived_bundle_id`, step 2b-iii): an own RFC 1951
//! inflater that reports the failures `zlib` reports with their texts, and a model of the three
//! Python layers above it, so that a reader gets the same bytes and meets the same failure at the
//! same point:
//!
//! - `zlib._ZlibDecompressor.decompress(data, max_length)` ([`Inflater::run`]): resumable, stops
//!   when `max_length` bytes are out, and loses the output of the call that fails;
//! - `gzip._GzipReader.read(size)` ([`GzReader`]): refills from the file 128 KiB at a time, header,
//!   trailer (crc and size) and zero padding rules, concatenated members, `_rewind`;
//! - `io.BufferedReader` over it with `DecompressReader.seek` ([`GzFile`]): the 128 KiB buffer, the
//!   direct reads of whole blocks, forward seeks by reading and discarding.
//!
//! Everything is pulled: nothing is decompressed that the caller did not ask for, and the memory
//! held is the compressed input, one 128 KiB buffer and the 32 KiB window, whatever the archive
//! holds after the point where the caller stops reading. The crate has no compression dependency
//! (D-008); the inflater follows zlib's `inflate` for the error taxonomy, not `puff`'s.

/// `io.DEFAULT_BUFFER_SIZE` of CPython 3.14: the buffer of `BufferedReader` and the size of its
/// raw reads, and `gzip.READ_BUFFER_SIZE`, the size of a refill from the compressed file.
const CHUNK: usize = 131_072;

use std::rc::Rc;

/// What a read beyond the available bytes raises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GzFail {
    /// `gzip.BadGzipFile(message)` (an `OSError`).
    BadGzipFile(String),
    /// `EOFError("Compressed file ended before the end-of-stream marker was reached")`.
    Eof,
    /// `zlib.error("Error -3 while decompressing data: <message>")`: the message after the colon.
    Zlib(String),
}

impl GzFail {
    /// `type(exc).__name__`.
    pub fn class(&self) -> &'static str {
        match self {
            GzFail::BadGzipFile(_) => "BadGzipFile",
            GzFail::Eof => "EOFError",
            GzFail::Zlib(_) => "error",
        }
    }

    /// `str(exc)`.
    pub fn message(&self) -> String {
        match self {
            GzFail::BadGzipFile(m) => m.clone(),
            GzFail::Eof => {
                "Compressed file ended before the end-of-stream marker was reached".to_owned()
            }
            GzFail::Zlib(m) => format!("Error -3 while decompressing data: {m}"),
        }
    }
}

enum Inflate {
    /// The input ended inside the stream.
    NeedInput,
    /// zlib's text for a stream it refuses.
    Data(&'static str),
    /// A code that matches no symbol; the caller names it (literal/length or distance).
    BadCode,
}

struct Bits<'a> {
    src: &'a [u8],
    /// The input available so far: bytes from here on are not there yet.
    limit: usize,
    pos: usize,
    buf: u32,
    cnt: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32, Inflate> {
        while self.cnt < n {
            if self.pos >= self.limit {
                return Err(Inflate::NeedInput);
            }
            let b = self.src[self.pos];
            self.pos += 1;
            self.buf |= u32::from(b) << self.cnt;
            self.cnt += 8;
        }
        let v = if n == 0 {
            0
        } else {
            self.buf & ((1u32 << n) - 1)
        };
        self.buf = if n >= 32 { 0 } else { self.buf >> n };
        self.cnt -= n;
        Ok(v)
    }
}

struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
    /// The longest code length in use, 0 for a set with no code at all.
    max: usize,
    kind: Kind,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Kind {
    Codes,
    Lens,
    Dists,
}

/// zlib's `inflate_table` acceptance rules: an over-subscribed set is refused, an incomplete one
/// too unless it is a literal/length or distance set holding one code of length 1; no code at all
/// is accepted (and fails on first use).
fn build(lengths: &[u8], kind: Kind) -> Result<Huffman, ()> {
    let mut count = [0u16; 16];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    let max = (1..16).rev().find(|&l| count[l] != 0).unwrap_or(0);
    count[0] = 0;
    if max == 0 {
        return Ok(Huffman {
            count,
            symbol: Vec::new(),
            max: 0,
            kind,
        });
    }
    let mut left: i32 = 1;
    for &c in &count[1..16] {
        left <<= 1;
        left -= i32::from(c);
        if left < 0 {
            return Err(());
        }
    }
    if left > 0 && (kind == Kind::Codes || max != 1) {
        return Err(());
    }
    let mut offs = [0u16; 16];
    for l in 1..15 {
        offs[l + 1] = offs[l] + count[l];
    }
    let mut symbol = vec![0u16; lengths.len()];
    for (s, &l) in lengths.iter().enumerate() {
        if l != 0 {
            symbol[usize::from(offs[usize::from(l)])] = s as u16;
            offs[usize::from(l)] += 1;
        }
    }
    Ok(Huffman {
        count,
        symbol,
        max,
        kind,
    })
}

/// zlib's table lookup: a code that matches nothing is met after as many bits as the longest
/// real code (one bit for an incomplete set, whose only code has length 1), and a set with no
/// code at all answers its one-bit invalid entry (which a code-length set reads as length 0).
fn decode_symbol(bits: &mut Bits, h: &Huffman) -> Result<u16, Inflate> {
    if h.max == 0 {
        bits.take(1)?;
        return if h.kind == Kind::Codes {
            Ok(0)
        } else {
            Err(Inflate::BadCode)
        };
    }
    let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
    for len in 1..=h.max {
        code |= bits.take(1)? as i32;
        let count = i32::from(h.count[len]);
        if code - count < first {
            return Ok(h.symbol[(index + (code - first)) as usize]);
        }
        index += count;
        first += count;
        first <<= 1;
        code <<= 1;
    }
    Err(Inflate::BadCode)
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn fixed() -> (Huffman, Huffman) {
    let mut l = [8u8; 288];
    l[144..256].fill(9);
    l[256..280].fill(7);
    let lit = build(&l, Kind::Lens).expect("the fixed literal/length code is complete");
    let dist = build(&[5u8; 32], Kind::Dists).expect("the fixed distance code is complete");
    (lit, dist)
}

fn dynamic(bits: &mut Bits) -> Result<(Huffman, Huffman), Inflate> {
    let nlen = bits.take(5)? as usize + 257;
    let ndist = bits.take(5)? as usize + 1;
    let ncode = bits.take(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err(Inflate::Data("too many length or distance symbols"));
    }
    let mut cl = [0u8; 19];
    for &o in ORDER.iter().take(ncode) {
        cl[o] = bits.take(3)? as u8;
    }
    let code = build(&cl, Kind::Codes).map_err(|()| Inflate::Data("invalid code lengths set"))?;
    let total = nlen + ndist;
    let mut lengths = vec![0u8; total];
    let mut i = 0;
    while i < total {
        let sym = decode_symbol(bits, &code)?;
        if sym < 16 {
            lengths[i] = sym as u8;
            i += 1;
            continue;
        }
        let (prev, rep) = match sym {
            16 => {
                if i == 0 {
                    return Err(Inflate::Data("invalid bit length repeat"));
                }
                (lengths[i - 1], 3 + bits.take(2)? as usize)
            }
            17 => (0, 3 + bits.take(3)? as usize),
            _ => (0, 11 + bits.take(7)? as usize),
        };
        if i + rep > total {
            return Err(Inflate::Data("invalid bit length repeat"));
        }
        lengths[i..i + rep].fill(prev);
        i += rep;
    }
    if lengths[256] == 0 {
        return Err(Inflate::Data("invalid code -- missing end-of-block"));
    }
    let lit = build(&lengths[..nlen], Kind::Lens)
        .map_err(|()| Inflate::Data("invalid literal/lengths set"))?;
    let dist = build(&lengths[nlen..], Kind::Dists)
        .map_err(|()| Inflate::Data("invalid distances set"))?;
    Ok((lit, dist))
}

/// What a [`Inflater::run`] call came to (`decompress(data, max_length)`).
enum Run {
    /// `max_length` bytes are out; more may follow.
    Full,
    /// The input given so far is used up inside the stream.
    NeedInput,
    /// The last block ended (`eof`).
    End,
    /// zlib's text for a stream it refuses.
    Err(&'static str),
}

enum St {
    Block,
    Stored {
        left: usize,
        last: bool,
    },
    Codes {
        lit: Rc<Huffman>,
        dist: Rc<Huffman>,
        last: bool,
    },
    Done,
}

/// One raw deflate stream as `zlib.decompressobj(-15)` reads it, resumable at symbol
/// granularity: a symbol that needs bytes not yet given is read again from its start.
struct Inflater {
    pos: usize,
    buf: u32,
    cnt: u32,
    window: Vec<u8>,
    wpos: usize,
    total: usize,
    pend_len: usize,
    pend_dist: usize,
    st: St,
    eof: bool,
}

impl Inflater {
    fn new(pos: usize) -> Self {
        Inflater {
            pos,
            buf: 0,
            cnt: 0,
            window: vec![0; 32768],
            wpos: 0,
            total: 0,
            pend_len: 0,
            pend_dist: 0,
            st: St::Block,
            eof: false,
        }
    }

    fn emit(&mut self, out: &mut Vec<u8>, b: u8) {
        out.push(b);
        self.window[self.wpos] = b;
        self.wpos = (self.wpos + 1) & 0x7fff;
        self.total += 1;
    }

    /// Decode from `raw[..limit]`, appending at most `max` bytes to `out`.
    fn run(&mut self, raw: &[u8], limit: usize, max: usize, out: &mut Vec<u8>) -> Run {
        let mut bits = Bits {
            src: raw,
            limit,
            pos: self.pos,
            buf: self.buf,
            cnt: self.cnt,
        };
        let r = self.run_inner(&mut bits, max, out);
        self.pos = bits.pos;
        self.buf = bits.buf;
        self.cnt = bits.cnt;
        r
    }

    fn run_inner(&mut self, bits: &mut Bits, max: usize, out: &mut Vec<u8>) -> Run {
        let start = out.len();
        loop {
            match std::mem::replace(&mut self.st, St::Done) {
                St::Done => return Run::End,
                St::Block => {
                    let snap = (bits.pos, bits.buf, bits.cnt);
                    let parsed = (|| -> Result<St, Inflate> {
                        let last = bits.take(1)? == 1;
                        match bits.take(2)? {
                            0 => {
                                bits.buf = 0;
                                bits.cnt = 0;
                                let len = bits.take(16)? as usize;
                                let nlen = bits.take(16)? as usize;
                                if len != (!nlen & 0xffff) {
                                    return Err(Inflate::Data("invalid stored block lengths"));
                                }
                                Ok(St::Stored { left: len, last })
                            }
                            1 => {
                                let (lit, dist) = fixed();
                                Ok(St::Codes {
                                    lit: Rc::new(lit),
                                    dist: Rc::new(dist),
                                    last,
                                })
                            }
                            2 => {
                                let (lit, dist) = dynamic(bits)?;
                                Ok(St::Codes {
                                    lit: Rc::new(lit),
                                    dist: Rc::new(dist),
                                    last,
                                })
                            }
                            _ => Err(Inflate::Data("invalid block type")),
                        }
                    })();
                    match parsed {
                        Ok(st) => self.st = st,
                        Err(Inflate::NeedInput) => {
                            (bits.pos, bits.buf, bits.cnt) = snap;
                            self.st = St::Block;
                            return Run::NeedInput;
                        }
                        Err(Inflate::Data(m)) => return Run::Err(m),
                        Err(Inflate::BadCode) => return Run::Err("invalid code lengths set"),
                    }
                }
                St::Stored { left, last } => {
                    let room = max - (out.len() - start);
                    let n = left.min(bits.limit - bits.pos).min(room);
                    for i in 0..n {
                        let b = bits.src[bits.pos + i];
                        self.emit(out, b);
                    }
                    bits.pos += n;
                    let left = left - n;
                    if left == 0 {
                        if last {
                            self.eof = true;
                            return Run::End;
                        }
                        self.st = St::Block;
                    } else {
                        self.st = St::Stored { left, last };
                        return if n == room { Run::Full } else { Run::NeedInput };
                    }
                }
                St::Codes { lit, dist, last } => {
                    let r = self.codes(bits, max, start, out, &lit, &dist);
                    match r {
                        Ok(true) => {
                            if last {
                                self.eof = true;
                                return Run::End;
                            }
                            self.st = St::Block;
                        }
                        Ok(false) => {
                            self.st = St::Codes { lit, dist, last };
                            return Run::Full;
                        }
                        Err(Inflate::NeedInput) => {
                            self.st = St::Codes { lit, dist, last };
                            return Run::NeedInput;
                        }
                        Err(Inflate::Data(m)) => return Run::Err(m),
                        Err(Inflate::BadCode) => return Run::Err("invalid literal/length code"),
                    }
                }
            }
        }
    }

    /// The symbols of one block: `Ok(true)` at its end-of-block code, `Ok(false)` when `max`
    /// bytes are out.
    fn codes(
        &mut self,
        bits: &mut Bits,
        max: usize,
        start: usize,
        out: &mut Vec<u8>,
        lit: &Huffman,
        dist: &Huffman,
    ) -> Result<bool, Inflate> {
        loop {
            while self.pend_len > 0 {
                if out.len() - start >= max {
                    return Ok(false);
                }
                let b = self.window[(self.wpos + 32768 - self.pend_dist) & 0x7fff];
                self.emit(out, b);
                self.pend_len -= 1;
            }
            if out.len() - start >= max {
                return Ok(false);
            }
            let snap = (bits.pos, bits.buf, bits.cnt);
            let total = self.total;
            let symbol = (|| -> Result<Option<(usize, usize)>, Inflate> {
                let sym = decode_symbol(bits, lit).map_err(|e| match e {
                    Inflate::BadCode => Inflate::Data("invalid literal/length code"),
                    other => other,
                })?;
                if sym < 256 {
                    return Ok(Some((usize::MAX, usize::from(sym))));
                }
                if sym == 256 {
                    return Ok(None);
                }
                let s = usize::from(sym - 257);
                if s >= 29 {
                    return Err(Inflate::Data("invalid literal/length code"));
                }
                let len = usize::from(LEN_BASE[s]) + bits.take(u32::from(LEN_EXTRA[s]))? as usize;
                let d = decode_symbol(bits, dist).map_err(|e| match e {
                    Inflate::BadCode => Inflate::Data("invalid distance code"),
                    other => other,
                })? as usize;
                if d >= 30 {
                    return Err(Inflate::Data("invalid distance code"));
                }
                let distance =
                    usize::from(DIST_BASE[d]) + bits.take(u32::from(DIST_EXTRA[d]))? as usize;
                if distance > total {
                    return Err(Inflate::Data("invalid distance too far back"));
                }
                Ok(Some((len, distance)))
            })();
            match symbol {
                Ok(None) => return Ok(true),
                Ok(Some((usize::MAX, byte))) => self.emit(out, byte as u8),
                Ok(Some((len, distance))) => {
                    self.pend_len = len;
                    self.pend_dist = distance;
                }
                Err(Inflate::NeedInput) => {
                    (bits.pos, bits.buf, bits.cnt) = snap;
                    return Err(Inflate::NeedInput);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn crc_table() -> &'static [u32; 256] {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        table
    })
}

/// `zlib.crc32(data, crc)`.
pub(crate) fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let table = crc_table();
    !data.iter().fold(!crc, |c, &b| {
        table[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}

#[cfg(test)]
pub(crate) fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

fn bad_magic(magic: &[u8]) -> GzFail {
    GzFail::BadGzipFile(format!(
        "Not a gzipped file ({})",
        crate::pyfmt::py_repr_bytes(magic)
    ))
}

/// Reads past the end of the bytes: `_read_exact`.
fn exact(raw: &[u8], pos: &mut usize, n: usize) -> Result<(), GzFail> {
    if raw.len() - *pos < n {
        return Err(GzFail::Eof);
    }
    *pos += n;
    Ok(())
}

/// `_read_gzip_header`: `Ok(false)` at a clean end of the file, no header.
fn header(raw: &[u8], pos: &mut usize) -> Result<bool, GzFail> {
    let magic = &raw[*pos..(*pos + 2).min(raw.len())];
    if magic.is_empty() {
        return Ok(false);
    }
    *pos += magic.len();
    if magic != [0x1f, 0x8b] {
        return Err(bad_magic(magic));
    }
    let fixed = *pos;
    exact(raw, pos, 8)?;
    let (method, flag) = (raw[fixed], raw[fixed + 1]);
    if method != 8 {
        return Err(GzFail::BadGzipFile("Unknown compression method".to_owned()));
    }
    if flag & 4 != 0 {
        let at = *pos;
        exact(raw, pos, 2)?;
        let extra = usize::from(raw[at]) | (usize::from(raw[at + 1]) << 8);
        exact(raw, pos, extra)?;
    }
    for bit in [8u8, 16] {
        if flag & bit != 0 {
            while *pos < raw.len() {
                let b = raw[*pos];
                *pos += 1;
                if b == 0 {
                    break;
                }
            }
        }
    }
    if flag & 2 != 0 {
        exact(raw, pos, 2)?;
    }
    Ok(true)
}

/// `gzip._GzipReader` over the compressed file (`DecompressReader` underneath).
struct GzReader<'a> {
    raw: &'a [u8],
    /// The position of the `_PaddedFile` (what `prepend` moves back).
    fp: usize,
    inf: Inflater,
    /// The input given to the decompressor so far.
    limit: usize,
    needs_input: bool,
    new_member: bool,
    crc: u32,
    stream_size: u64,
    /// `DecompressReader._pos`: the decompressed position.
    pos: u64,
}

impl<'a> GzReader<'a> {
    fn new(raw: &'a [u8]) -> Self {
        GzReader {
            raw,
            fp: 0,
            inf: Inflater::new(0),
            limit: 0,
            needs_input: true,
            new_member: true,
            crc: 0,
            stream_size: 0,
            pos: 0,
        }
    }

    fn rewind(&mut self) {
        *self = GzReader::new(self.raw);
    }

    /// `_read_eof`: the trailer, then the zero padding.
    fn read_eof(&mut self) -> Result<(), GzFail> {
        if self.raw.len() - self.fp < 8 {
            self.fp = self.raw.len();
            return Err(GzFail::Eof);
        }
        let r = &self.raw[self.fp..self.fp + 8];
        let stored_crc = u32::from_le_bytes(r[..4].try_into().expect("4 bytes"));
        let stored_size = u32::from_le_bytes(r[4..].try_into().expect("4 bytes"));
        self.fp += 8;
        if stored_crc != self.crc {
            return Err(GzFail::BadGzipFile(format!(
                "CRC check failed {:#x} != {:#x}",
                stored_crc, self.crc
            )));
        }
        if u64::from(stored_size) != self.stream_size & 0xffff_ffff {
            return Err(GzFail::BadGzipFile(
                "Incorrect length of data produced".to_owned(),
            ));
        }
        while self.raw.get(self.fp) == Some(&0) {
            self.fp += 1;
        }
        Ok(())
    }

    /// `_GzipReader.read(size)`: up to `size` bytes, empty at the end of the file.
    fn read(&mut self, size: usize) -> Result<Vec<u8>, GzFail> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        loop {
            if self.inf.eof {
                self.read_eof()?;
                self.new_member = true;
                self.inf = Inflater::new(self.fp);
                self.limit = self.fp;
                self.needs_input = true;
            }
            if self.new_member {
                self.crc = 0;
                self.stream_size = 0;
                if !header(self.raw, &mut self.fp)? {
                    return Ok(Vec::new());
                }
                self.new_member = false;
                self.inf = Inflater::new(self.fp);
                self.limit = self.fp;
                self.needs_input = true;
            }
            let fed = if self.needs_input {
                let n = CHUNK.min(self.raw.len() - self.fp);
                self.fp += n;
                self.limit = self.fp;
                n
            } else {
                0
            };
            match self.inf.run(self.raw, self.limit, size, &mut out) {
                Run::Err(m) => return Err(GzFail::Zlib(m.to_owned())),
                Run::Full => self.needs_input = self.inf.pos >= self.limit,
                Run::NeedInput => self.needs_input = true,
                Run::End => {
                    self.needs_input = false;
                    // the unused tail of the input goes back to the file
                    self.fp = self.inf.pos;
                    self.limit = self.inf.pos;
                }
            }
            if !out.is_empty() {
                break;
            }
            if fed == 0 {
                return Err(GzFail::Eof);
            }
        }
        self.crc = crc32_update(self.crc, &out);
        self.stream_size += out.len() as u64;
        self.pos += out.len() as u64;
        Ok(out)
    }

    /// `DecompressReader.seek(target)`: a backward seek rewinds, a forward one reads and discards.
    fn seek(&mut self, target: u64) -> Result<u64, GzFail> {
        let mut offset = if target < self.pos {
            self.rewind();
            target
        } else {
            target - self.pos
        };
        while offset > 0 {
            let data = self.read(CHUNK.min(usize::try_from(offset).unwrap_or(usize::MAX)))?;
            if data.is_empty() {
                break;
            }
            offset -= data.len() as u64;
        }
        Ok(self.pos)
    }
}

/// `gzip.GzipFile(path, "rb")`: [`GzReader`] under an `io.BufferedReader`.
pub struct GzFile<'a> {
    raw: GzReader<'a>,
    buf: Vec<u8>,
    pos: usize,
    read_end: usize,
    /// The raw position at `read_end`.
    abs: u64,
}

impl<'a> GzFile<'a> {
    pub fn new(raw: &'a [u8]) -> Self {
        GzFile {
            raw: GzReader::new(raw),
            buf: Vec::new(),
            pos: 0,
            read_end: 0,
            abs: 0,
        }
    }

    /// `read(n)`, CPython's `_bufferedreader_read_generic`: from the buffer, then whole blocks
    /// straight from the raw reader, then one block into the buffer.
    pub fn read(&mut self, n: usize) -> Result<Vec<u8>, GzFail> {
        let avail = self.read_end - self.pos;
        if n <= avail {
            let r = self.buf[self.pos..self.pos + n].to_vec();
            self.pos += n;
            return Ok(r);
        }
        let mut res: Vec<u8> = self.buf[self.pos..self.read_end].to_vec();
        let mut remaining = n - avail;
        self.pos = 0;
        self.read_end = 0;
        self.buf.clear();
        while remaining > 0 {
            let r = remaining / CHUNK * CHUNK;
            if r == 0 {
                break;
            }
            let got = self.raw.read(r)?;
            self.abs += got.len() as u64;
            if got.is_empty() {
                return Ok(res);
            }
            remaining -= got.len();
            res.extend_from_slice(&got);
        }
        while remaining > 0 && self.read_end < CHUNK {
            let got = self.raw.read(CHUNK - self.read_end)?;
            self.abs += got.len() as u64;
            if got.is_empty() {
                return Ok(res);
            }
            self.buf = got;
            self.read_end = self.buf.len();
            let take = remaining.min(self.read_end);
            res.extend_from_slice(&self.buf[..take]);
            self.pos = take;
            remaining -= take;
            if remaining == 0 {
                break;
            }
            // the whole buffer was consumed and more is wanted: the next fill starts afresh
            self.pos = 0;
            self.read_end = 0;
            self.buf.clear();
        }
        Ok(res)
    }

    /// `tell()`: the logical position.
    pub fn tell(&self) -> u64 {
        self.abs - (self.read_end - self.pos) as u64
    }

    /// `seek(target)` (absolute): inside the buffer it moves, otherwise the raw reader seeks.
    pub fn seek(&mut self, target: u64) -> Result<(), GzFail> {
        let avail = self.read_end - self.pos;
        let current = self.abs - avail as u64;
        if avail > 0 {
            let offset = i128::from(target) - i128::from(current);
            if offset >= -(self.pos as i128) && offset <= avail as i128 {
                self.pos = (self.pos as i128 + offset) as usize;
                return Ok(());
            }
        }
        self.pos = 0;
        self.read_end = 0;
        self.buf.clear();
        self.abs = self.raw.seek(target)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything a reader gets with `read(1)` until the end or a failure.
    fn read_all(raw: &[u8]) -> (Vec<u8>, Option<GzFail>) {
        let mut f = GzFile::new(raw);
        let mut out = Vec::new();
        loop {
            match f.read(1) {
                Ok(b) if b.is_empty() => return (out, None),
                Ok(b) => out.extend(b),
                Err(e) => return (out, Some(e)),
            }
        }
    }

    // `gzip.compress(b"hello hello hello\n", mtime=0)`
    const HELLO_GZ: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9,
        0x57, 0xc8, 0x40, 0x90, 0x5c, 0x00, 0x3b, 0x7c, 0x8a, 0xdf, 0x12, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn reads_a_member_and_reports_a_clean_end() {
        let (d, f) = read_all(HELLO_GZ);
        assert_eq!(d, b"hello hello hello\n");
        assert!(f.is_none());
    }

    #[test]
    fn concatenated_members_and_zero_padding() {
        let mut raw = HELLO_GZ.to_vec();
        raw.extend_from_slice(&[0, 0, 0]);
        raw.extend_from_slice(HELLO_GZ);
        let (d, f) = read_all(&raw);
        assert_eq!(d, b"hello hello hello\nhello hello hello\n");
        assert!(f.is_none());
    }

    #[test]
    fn a_bad_trailer_is_met_after_the_data() {
        let mut raw = HELLO_GZ.to_vec();
        let n = raw.len();
        raw[n - 8] ^= 1;
        let (d, f) = read_all(&raw);
        assert_eq!(d, b"hello hello hello\n");
        assert_eq!(
            f.unwrap().message(),
            "CRC check failed 0xdf8a7c3a != 0xdf8a7c3b"
        );
        let mut raw = HELLO_GZ.to_vec();
        raw[n - 1] ^= 1;
        assert_eq!(
            read_all(&raw).1.unwrap().message(),
            "Incorrect length of data produced"
        );
    }

    #[test]
    fn header_failures() {
        assert_eq!(
            read_all(b"\x1f").1.unwrap().message(),
            "Not a gzipped file (b'\\x1f')"
        );
        assert_eq!(
            read_all(&[0x1f, 0x8b, 9, 0, 0, 0, 0, 0, 0, 0])
                .1
                .unwrap()
                .message(),
            "Unknown compression method"
        );
        assert_eq!(read_all(&[0x1f, 0x8b, 8]).1, Some(GzFail::Eof));
        assert!(read_all(b"").1.is_none());
    }

    #[test]
    fn a_truncated_stream_is_an_eof() {
        assert_eq!(read_all(&HELLO_GZ[..16]).1, Some(GzFail::Eof));
    }

    #[test]
    fn a_dynamic_block_with_no_code_length_code_waits_for_input() {
        // every code-length symbol reads as length 0 (one bit each), so 160 zero bits end the input
        let mut raw = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 0x05, 0xe0, 0, 0, 0, 0];
        raw.extend(vec![0u8; 20]);
        assert_eq!(read_all(&raw).1, Some(GzFail::Eof));
    }

    #[test]
    fn zlib_texts() {
        // block type 3
        let raw = [
            0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let (d, f) = read_all(&raw);
        assert_eq!(
            f.unwrap().message(),
            "Error -3 while decompressing data: invalid block type"
        );
        assert!(d.is_empty());
    }

    #[test]
    fn a_failure_loses_the_output_of_its_own_call_only() {
        // member 1 is good, member 2 is bad: the bytes of member 1 are read first
        let mut raw = HELLO_GZ.to_vec();
        raw.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0, 0x07, 0, 0, 0, 0]);
        let (d, f) = read_all(&raw);
        assert_eq!(d, b"hello hello hello\n");
        assert_eq!(f.unwrap().class(), "error");
    }

    #[test]
    fn seek_forward_reads_and_backward_rewinds() {
        let mut f = GzFile::new(HELLO_GZ);
        f.seek(6).unwrap();
        assert_eq!(f.read(5).unwrap(), b"hello");
        f.seek(0).unwrap();
        assert_eq!(f.read(5).unwrap(), b"hello");
        f.seek(100).unwrap();
        assert!(f.read(1).unwrap().is_empty());
    }
}
