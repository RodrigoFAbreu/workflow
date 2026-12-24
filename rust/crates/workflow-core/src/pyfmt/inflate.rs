//! Raw deflate (RFC 1951) as Python's `zlib._ZlibDecompressor(wbits=-15)` decodes it: the same
//! bytes, the same refusals in zlib's words, and each refusal in the same call.
//!
//! The last point needs care. When the output limit is reached, zlib still reads on until the
//! next symbol that writes something, so an error or the end of the stream just behind the limit
//! belongs to the call that reached it, and an error loses that call's output.

const WINDOW: usize = 32768;
/// The symbol of a code that zlib marks invalid.
const INVALID: u16 = 0xfff;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// A Huffman code as one lookup table, indexed by the next `mask` bits of the input. An entry is
/// the symbol and, in the low four bits, its code length.
#[derive(Default)]
struct Table {
    entries: Vec<u16>,
    mask: u64,
}

/// `inflate_table`: `None` for an over-subscribed set of lengths, and for an incomplete one
/// unless it is a single one-bit code. `empty` is the symbol that a set without any code gives.
fn table(lengths: &[u8], single_allowed: bool, empty: u16) -> Option<Table> {
    let mut count = [0u16; 16];
    for &length in lengths {
        count[usize::from(length)] += 1;
    }
    let longest = (1..16).rev().find(|&length| count[length] != 0);
    let Some(longest) = longest else {
        return Some(Table {
            entries: vec![empty << 4 | 1; 2],
            mask: 1,
        });
    };
    let mut left = 1i32;
    let mut next = [0u32; 16];
    for length in 1..16 {
        left = (left << 1) - i32::from(count[length]);
        if left < 0 {
            return None;
        }
        if length < 15 {
            next[length + 1] = (next[length] + u32::from(count[length])) << 1;
        }
    }
    if left > 0 && !(single_allowed && longest == 1) {
        return None;
    }
    let mut entries = vec![INVALID << 4 | 1; 1 << longest];
    for (symbol, &length) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
        let code = next[usize::from(length)];
        next[usize::from(length)] += 1;
        let first = (code.reverse_bits() >> (32 - u32::from(length))) as usize;
        for entry in entries.iter_mut().skip(first).step_by(1 << length) {
            *entry = (symbol as u16) << 4 | u16::from(length);
        }
    }
    let mask = entries.len() as u64 - 1;
    Some(Table { entries, mask })
}

#[derive(Clone, Copy)]
enum State {
    BlockHeader,
    StoredLength,
    Stored(usize),
    DynamicHeader,
    /// Reading the code lengths of the code-length code; this many are read.
    CodeLengths(usize),
    /// Reading the lengths of the two codes; this many are read.
    Lengths(usize),
    Symbols,
    /// `length` bytes from `distance` back are to be written.
    Copy {
        length: usize,
        distance: usize,
    },
    Literal(u8),
}

/// Why a call to [`Inflate::run`] ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The output limit is reached and more output is waiting.
    Full,
    /// Every input byte is used.
    Starved,
    /// The stream ended.
    End,
}

/// The input of one call.
struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
}

pub(crate) struct Inflate {
    state: State,
    last_block: bool,
    /// Input bits that are read but not used; fewer than a byte between two symbols.
    hold: u64,
    held: u32,
    window: Vec<u8>,
    /// Bytes written so far.
    written: usize,
    lengths: [u8; 320],
    /// The numbers of literal/length, distance and code-length codes.
    counts: (usize, usize, usize),
    codes: Table,
    literals: Table,
    distances: Table,
}

impl Inflate {
    pub(crate) fn new() -> Self {
        Inflate {
            state: State::BlockHeader,
            last_block: false,
            hold: 0,
            held: 0,
            window: vec![0; WINDOW],
            written: 0,
            lengths: [0; 320],
            counts: (0, 0, 0),
            codes: Table::default(),
            literals: Table::default(),
            distances: Table::default(),
        }
    }

    fn pull(&mut self, input: &mut Input) -> Option<()> {
        let byte = *input.bytes.get(input.at)?;
        input.at += 1;
        self.hold |= u64::from(byte) << self.held;
        self.held += 8;
        Some(())
    }

    /// The `count` bits behind the first `used` ones, which stay in `hold`.
    fn peek(&mut self, input: &mut Input, used: &mut u32, count: u32) -> Option<usize> {
        while self.held < *used + count {
            self.pull(input)?;
        }
        let bits = self.hold >> *used & ((1 << count) - 1);
        *used += count;
        Some(bits as usize)
    }

    /// The symbol behind the first `used` bits. Reads no byte that its code does not need.
    fn symbol(
        &mut self,
        input: &mut Input,
        used: &mut u32,
        code: fn(&Self) -> &Table,
    ) -> Option<u16> {
        loop {
            let table = code(self);
            let entry = table.entries[(self.hold >> *used & table.mask) as usize];
            let length = u32::from(entry & 15);
            if *used + length <= self.held {
                *used += length;
                return Some(entry >> 4);
            }
            self.pull(input)?;
        }
    }

    fn drop_bits(&mut self, count: u32) {
        self.hold >>= count;
        self.held -= count;
    }

    fn write(&mut self, out: &mut Vec<u8>, byte: u8) {
        out.push(byte);
        self.window[self.written % WINDOW] = byte;
        self.written += 1;
    }

    /// Decodes `bytes[*at..]` and appends at most `limit` bytes to `out`. The error is zlib's
    /// text; what this call wrote is lost with it.
    pub(crate) fn run(
        &mut self,
        bytes: &[u8],
        at: &mut usize,
        limit: usize,
        out: &mut Vec<u8>,
    ) -> Result<Stop, &'static str> {
        let mut input = Input { bytes, at: *at };
        let end = out.len().saturating_add(limit);
        let stop = loop {
            match self.step(&mut input, end, out) {
                Some(Ok(None)) => {}
                Some(Ok(Some(stop))) => break Ok(stop),
                Some(Err(text)) => break Err(text),
                None => break Ok(Stop::Starved),
            }
        };
        *at = input.at;
        stop
    }

    /// One step of the stream; `None` when the input ends before it.
    fn step(
        &mut self,
        input: &mut Input,
        end: usize,
        out: &mut Vec<u8>,
    ) -> Option<Result<Option<Stop>, &'static str>> {
        let mut used = 0;
        self.state = match self.state {
            State::BlockHeader if self.last_block => {
                // Whole bytes are never held here, so the unused input starts at `input.at`.
                return Some(Ok(Some(Stop::End)));
            }
            State::BlockHeader => {
                let header = self.peek(input, &mut used, 3)?;
                self.drop_bits(used);
                self.last_block = header & 1 == 1;
                match header >> 1 {
                    0 => State::StoredLength,
                    1 => {
                        let mut lengths = [8; 288];
                        lengths[144..256].fill(9);
                        lengths[256..280].fill(7);
                        self.literals = table(&lengths, false, INVALID)?;
                        self.distances = table(&[5; 32], false, INVALID)?;
                        State::Symbols
                    }
                    2 => State::DynamicHeader,
                    _ => return Some(Err("invalid block type")),
                }
            }
            State::StoredLength => {
                self.drop_bits(self.held % 8);
                let length = self.peek(input, &mut used, 32)?;
                self.drop_bits(used);
                if length & 0xffff != !(length >> 16) & 0xffff {
                    return Some(Err("invalid stored block lengths"));
                }
                State::Stored(length & 0xffff)
            }
            State::Stored(0) => State::BlockHeader,
            State::Stored(left) => {
                let count = left.min(end - out.len()).min(input.bytes.len() - input.at);
                if count == 0 {
                    return (out.len() == end).then_some(Ok(Some(Stop::Full)));
                }
                for byte in &input.bytes[input.at..input.at + count] {
                    self.write(out, *byte);
                }
                input.at += count;
                State::Stored(left - count)
            }
            State::DynamicHeader => {
                let header = self.peek(input, &mut used, 14)?;
                self.drop_bits(used);
                self.counts = (
                    (header & 31) + 257,
                    (header >> 5 & 31) + 1,
                    (header >> 10) + 4,
                );
                if self.counts.0 > 286 || self.counts.1 > 30 {
                    return Some(Err("too many length or distance symbols"));
                }
                self.lengths = [0; 320];
                State::CodeLengths(0)
            }
            State::CodeLengths(read) if read < self.counts.2 => {
                let length = self.peek(input, &mut used, 3)?;
                self.drop_bits(used);
                self.lengths[CODE_LENGTH_ORDER[read]] = length as u8;
                State::CodeLengths(read + 1)
            }
            State::CodeLengths(_) => {
                match table(&self.lengths[..19], false, 0) {
                    Some(codes) => self.codes = codes,
                    None => return Some(Err("invalid code lengths set")),
                }
                State::Lengths(0)
            }
            State::Lengths(read) if read < self.counts.0 + self.counts.1 => {
                let symbol = self.symbol(input, &mut used, |s| &s.codes)?;
                let (value, repeat) = match symbol {
                    16 => (None, 3 + self.peek(input, &mut used, 2)?),
                    17 => (Some(0), 3 + self.peek(input, &mut used, 3)?),
                    18 => (Some(0), 11 + self.peek(input, &mut used, 7)?),
                    length => (Some(length as u8), 1),
                };
                self.drop_bits(used);
                let value = value.or_else(|| Some(self.lengths[read.checked_sub(1)?]));
                match value {
                    Some(value) if read + repeat <= self.counts.0 + self.counts.1 => {
                        self.lengths[read..read + repeat].fill(value);
                    }
                    _ => return Some(Err("invalid bit length repeat")),
                }
                State::Lengths(read + repeat)
            }
            State::Lengths(read) => {
                if self.lengths[256] == 0 {
                    return Some(Err("invalid code -- missing end-of-block"));
                }
                let (literals, distances) = self.lengths[..read].split_at(self.counts.0);
                let Some(literals) = table(literals, true, INVALID) else {
                    return Some(Err("invalid literal/lengths set"));
                };
                let Some(distances) = table(distances, true, INVALID) else {
                    return Some(Err("invalid distances set"));
                };
                (self.literals, self.distances) = (literals, distances);
                State::Symbols
            }
            State::Symbols => {
                let symbol = usize::from(self.symbol(input, &mut used, |s| &s.literals)?);
                let next = match symbol {
                    0..=255 => State::Literal(symbol as u8),
                    256 => State::BlockHeader,
                    257..=285 => {
                        let extra = u32::from(LENGTH_EXTRA[symbol - 257]);
                        let length = usize::from(LENGTH_BASE[symbol - 257])
                            + self.peek(input, &mut used, extra)?;
                        let code = usize::from(self.symbol(input, &mut used, |s| &s.distances)?);
                        let Some(&base) = DISTANCE_BASE.get(code) else {
                            return Some(Err("invalid distance code"));
                        };
                        let extra = u32::from(DISTANCE_EXTRA[code]);
                        let distance = usize::from(base) + self.peek(input, &mut used, extra)?;
                        if distance > self.written {
                            return Some(Err("invalid distance too far back"));
                        }
                        State::Copy { length, distance }
                    }
                    _ => return Some(Err("invalid literal/length code")),
                };
                self.drop_bits(used);
                next
            }
            State::Copy { length: 0, .. } => State::Symbols,
            State::Literal(_) | State::Copy { .. } if out.len() == end => {
                return Some(Ok(Some(Stop::Full)));
            }
            State::Literal(byte) => {
                self.write(out, byte);
                State::Symbols
            }
            State::Copy { length, distance } => {
                let count = length.min(end - out.len());
                for _ in 0..count {
                    let byte = self.window[(self.written - distance) % WINDOW];
                    self.write(out, byte);
                }
                State::Copy {
                    length: length - count,
                    distance,
                }
            }
        };
        Some(Ok(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block with dynamic codes, a zero and 258 copies of it; a stored `bc`; and what is no
    /// part of the stream.
    const STREAM: [u8; 28] = [
        0xec, 0xe0, 0xdb, 0x92, 0x24, 0x49, 0x92, 0x2c, 0xcb, 0xd2, 0xff, 0x7f, 0x35, 0xfd, 0x08,
        0x62, 0x1c, 0x02, 0x00, 0xfd, 0xff, 0x62, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    fn decode(chunk: usize, limit: usize) -> (Vec<u8>, usize) {
        let (mut inflate, mut out, mut at) = (Inflate::new(), Vec::new(), 0);
        for _ in 0..2000 {
            let given = (at + chunk).min(STREAM.len());
            let before = out.len();
            let stop = inflate.run(&STREAM[..given], &mut at, limit, &mut out);
            assert!(out.len() - before <= limit);
            if stop.unwrap() == Stop::End {
                return (out, at);
            }
        }
        panic!("no end with {chunk} bytes in and {limit} out");
    }

    #[test]
    fn the_sizes_of_the_calls_do_not_change_the_output() {
        let expected = [&[0; 259][..], b"bc"].concat();
        for chunk in 1..STREAM.len() {
            for limit in [1, 2, 3, 257, 258, 259, 260, 1000] {
                assert_eq!(decode(chunk, limit), (expected.clone(), STREAM.len() - 5));
            }
        }
    }
}
