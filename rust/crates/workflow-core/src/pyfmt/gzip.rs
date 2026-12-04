//! Reading a gzip file as Python's `gzip.GzipFile` does, for the one caller that needs it
//! (`tarfile.open(path)` in `compute_archived_bundle_id`, step 2b-iii): an own RFC 1951 inflater
//! that reports the failures `zlib` reports with their texts, the `_GzipReader` header, trailer
//! and padding rules, and the point up to which a reader gets data before the failure.
//!
//! The crate has no compression dependency (D-008), so the inflater is written here. It follows
//! zlib's `inflate` for the error taxonomy (`invalid block type`, `invalid stored block lengths`,
//! `invalid distance too far back`, ...), not `puff`'s.
//!
//! **Laziness.** Python reads the stream as the caller asks, so a damaged tail is never seen by a
//! caller that stops reading before it (`tarfile` stops at the end-of-archive blocks, long before
//! the trailer). [`Decoded`] therefore carries the bytes a reader can get and the failure it
//! meets when it asks for more. A failure inside the deflate data loses the whole 128 KiB chunk
//! `BufferedReader` asked for (`io.DEFAULT_BUFFER_SIZE` of CPython 3.14); a failure of the header,
//! trailer or an early end of the file is met after all the bytes before it.

/// `io.DEFAULT_BUFFER_SIZE` of CPython 3.14: the size of each read the buffered gzip reader makes.
const CHUNK: usize = 131_072;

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

/// The result of reading a whole gzip file: the bytes a reader gets, and the failure it meets
/// when it asks for the byte after them (`None`: the stream ended cleanly there).
#[derive(Debug)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub fail: Option<GzFail>,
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
    pos: usize,
    buf: u32,
    cnt: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32, Inflate> {
        while self.cnt < n {
            let b = *self.src.get(self.pos).ok_or(Inflate::NeedInput)?;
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

fn codes(
    bits: &mut Bits,
    out: &mut Vec<u8>,
    start: usize,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), Inflate> {
    loop {
        let sym = decode_symbol(bits, lit).map_err(|e| match e {
            Inflate::BadCode => Inflate::Data("invalid literal/length code"),
            other => other,
        })?;
        if sym < 256 {
            out.push(sym as u8);
            continue;
        }
        if sym == 256 {
            return Ok(());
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
        let distance = usize::from(DIST_BASE[d]) + bits.take(u32::from(DIST_EXTRA[d]))? as usize;
        if distance > out.len() - start {
            return Err(Inflate::Data("invalid distance too far back"));
        }
        for _ in 0..len {
            out.push(out[out.len() - distance]);
        }
    }
}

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

/// One raw deflate stream from `src`: appends to `out` (everything produced before a failure
/// stays there) and returns the number of input bytes the stream used.
fn inflate(src: &[u8], out: &mut Vec<u8>) -> Result<usize, Inflate> {
    let start = out.len();
    let mut bits = Bits {
        src,
        pos: 0,
        buf: 0,
        cnt: 0,
    };
    loop {
        let last = bits.take(1)?;
        match bits.take(2)? {
            0 => {
                bits.buf = 0;
                bits.cnt = 0;
                let len = bits.take(16)? as usize;
                let nlen = bits.take(16)? as usize;
                if len != (!nlen & 0xffff) {
                    return Err(Inflate::Data("invalid stored block lengths"));
                }
                let avail = src.len() - bits.pos;
                let n = len.min(avail);
                out.extend_from_slice(&src[bits.pos..bits.pos + n]);
                bits.pos += n;
                if n < len {
                    return Err(Inflate::NeedInput);
                }
            }
            1 => {
                let (lit, dist) = fixed();
                codes(&mut bits, out, start, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = dynamic(&mut bits)?;
                codes(&mut bits, out, start, &lit, &dist)?;
            }
            _ => return Err(Inflate::Data("invalid block type")),
        }
        if last == 1 {
            return Ok(bits.pos);
        }
    }
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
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
    !data.iter().fold(!0u32, |c, &b| {
        table[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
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

/// Read the whole of `raw` as a gzip file (members concatenated, zero padding between them).
pub fn decode(raw: &[u8]) -> Decoded {
    let mut out: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    let finish = |out: Vec<u8>, fail: GzFail| Decoded {
        data: out,
        fail: Some(fail),
    };
    loop {
        match header(raw, &mut pos) {
            Ok(true) => {}
            Ok(false) => {
                return Decoded {
                    data: out,
                    fail: None,
                }
            }
            Err(f) => return finish(out, f),
        }
        let member_start = out.len();
        match inflate(&raw[pos..], &mut out) {
            Ok(used) => pos += used,
            Err(Inflate::NeedInput) => return finish(out, GzFail::Eof),
            Err(e @ (Inflate::Data(_) | Inflate::BadCode)) => {
                let m = match e {
                    Inflate::Data(m) => m,
                    _ => "invalid literal/length code",
                };
                // the chunk being produced when zlib failed is lost
                let keep = out.len() / CHUNK * CHUNK;
                out.truncate(keep);
                return finish(out, GzFail::Zlib(m.to_owned()));
            }
        }
        // `_read_eof`
        if raw.len() - pos < 8 {
            return finish(out, GzFail::Eof);
        }
        let stored_crc = u32::from_le_bytes(raw[pos..pos + 4].try_into().expect("4 bytes"));
        let stored_size = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().expect("4 bytes"));
        pos += 8;
        let member = &out[member_start..];
        let computed = crc32(member);
        if stored_crc != computed {
            return finish(
                out,
                GzFail::BadGzipFile(format!(
                    "CRC check failed {:#x} != {:#x}",
                    stored_crc, computed
                )),
            );
        }
        if stored_size != (member.len() as u64 & 0xffff_ffff) as u32 {
            return finish(
                out,
                GzFail::BadGzipFile("Incorrect length of data produced".to_owned()),
            );
        }
        while raw.get(pos) == Some(&0) {
            pos += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `gzip.compress(b"hello hello hello\n", mtime=0)`
    const HELLO_GZ: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9,
        0x57, 0xc8, 0x40, 0x90, 0x5c, 0x00, 0x3b, 0x7c, 0x8a, 0xdf, 0x12, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn reads_a_member_and_reports_a_clean_end() {
        let d = decode(HELLO_GZ);
        assert_eq!(d.data, b"hello hello hello\n");
        assert!(d.fail.is_none());
    }

    #[test]
    fn concatenated_members_and_zero_padding() {
        let mut raw = HELLO_GZ.to_vec();
        raw.extend_from_slice(&[0, 0, 0]);
        raw.extend_from_slice(HELLO_GZ);
        let d = decode(&raw);
        assert_eq!(d.data, b"hello hello hello\nhello hello hello\n");
        assert!(d.fail.is_none());
    }

    #[test]
    fn a_bad_trailer_is_met_after_the_data() {
        let mut raw = HELLO_GZ.to_vec();
        let n = raw.len();
        raw[n - 8] ^= 1;
        let d = decode(&raw);
        assert_eq!(d.data, b"hello hello hello\n");
        assert_eq!(
            d.fail.unwrap().message(),
            "CRC check failed 0xdf8a7c3a != 0xdf8a7c3b"
        );
    }

    #[test]
    fn header_failures() {
        assert_eq!(
            decode(b"\x1f").fail.unwrap().message(),
            "Not a gzipped file (b'\\x1f')"
        );
        assert_eq!(
            decode(&[0x1f, 0x8b, 9, 0, 0, 0, 0, 0, 0, 0])
                .fail
                .unwrap()
                .message(),
            "Unknown compression method"
        );
        assert_eq!(decode(&[0x1f, 0x8b, 8]).fail, Some(GzFail::Eof));
        assert!(decode(b"").fail.is_none());
    }

    #[test]
    fn a_truncated_stream_is_an_eof() {
        let d = decode(&HELLO_GZ[..16]);
        assert_eq!(d.fail, Some(GzFail::Eof));
    }

    #[test]
    fn a_dynamic_block_with_no_code_length_code_waits_for_input() {
        // every code-length symbol reads as length 0 (one bit each), so 160 zero bits end the input
        let mut raw = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 0x05, 0xe0, 0, 0, 0, 0];
        raw.extend(vec![0u8; 20]);
        let d = decode(&raw);
        assert_eq!(d.fail, Some(GzFail::Eof));
    }

    #[test]
    fn zlib_texts() {
        // block type 3
        let raw = [
            0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let d = decode(&raw);
        assert_eq!(
            d.fail.unwrap().message(),
            "Error -3 while decompressing data: invalid block type"
        );
        assert!(d.data.is_empty());
    }
}
