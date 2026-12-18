//! The PAX subset of CPython's streaming tar writer used by retention.

use std::io::{self, Read, Write};

use crate::pyfmt::os::str_units;
use crate::tar_header::{
    checksums, octal_fits, padding, put_octal, put_text, BLOCKSIZE, RECORDSIZE,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    File,
    Directory,
    Symlink,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "dir",
            Self::Symlink => "symlink",
        }
    }

    fn flag(self) -> u8 {
        match self {
            Self::File => b'0',
            Self::Directory => b'5',
            Self::Symlink => b'2',
        }
    }
}

/// Names are in filesystem encoding (UTF-8 with Python's surrogateescape).
#[derive(Default)]
pub struct TarInfo<'a> {
    pub name: &'a [u8],
    pub kind: Kind,
    pub mode: u32,
    pub mtime: i64,
    pub size: u64,
    pub linkname: &'a [u8],
    pub uid: i64,
    pub gid: i64,
    pub uname: &'a [u8],
    pub gname: &'a [u8],
}

fn ascii_replace(value: &[u8]) -> Vec<u8> {
    str_units(value)
        .into_iter()
        .map(|code| if code < 128 { code as u8 } else { b'?' })
        .collect()
}

fn base_header(typ: u8, name: &[u8], mode: u32) -> [u8; BLOCKSIZE] {
    let mut block = [0; BLOCKSIZE];
    put_text(&mut block[..100], name);
    put_octal(&mut block[100..108], i128::from(mode & 0o7777));
    block[156] = typ;
    block[257..265].copy_from_slice(b"ustar\x0000");
    block
}

fn finish_header(mut block: [u8; BLOCKSIZE]) -> [u8; BLOCKSIZE] {
    let (sum, _) = checksums(&block);
    put_octal(&mut block[148..155], sum);
    block[155] = b' ';
    block
}

fn pax_record(out: &mut Vec<u8>, key: &str, value: &[u8]) {
    let base = key.len() + value.len() + 3;
    let mut len = base + 1;
    loop {
        let next = base + len.ilog10() as usize + 1;
        if next == len {
            break;
        }
        len = next;
    }
    out.extend_from_slice(format!("{len} {key}=").as_bytes());
    out.extend_from_slice(value);
    out.push(b'\n');
}

impl TarInfo<'_> {
    pub fn header(&self) -> Vec<u8> {
        let mut name = self.name.to_vec();
        if self.kind == Kind::Directory && !name.ends_with(b"/") {
            name.push(b'/');
        }
        let mut header = base_header(self.kind.flag(), &ascii_replace(&name), self.mode);
        let mut records = Vec::new();
        let fields = [
            ("path", name.as_slice(), 100),
            ("linkpath", self.linkname, 100),
            ("uname", self.uname, 32),
            ("gname", self.gname, 32),
        ];
        if fields
            .iter()
            .any(|(_, value, _)| std::str::from_utf8(value).is_err())
        {
            records.extend_from_slice(b"21 hdrcharset=BINARY\n");
        }
        for (key, value, width) in fields {
            if !value.is_ascii() || value.len() > width {
                pax_record(&mut records, key, value);
            }
        }
        put_text(&mut header[157..257], &ascii_replace(self.linkname));
        put_text(&mut header[265..297], &ascii_replace(self.uname));
        put_text(&mut header[297..329], &ascii_replace(self.gname));
        for (key, value, field) in [
            ("uid", i128::from(self.uid), 108..116),
            ("gid", i128::from(self.gid), 116..124),
            ("size", i128::from(self.size), 124..136),
            ("mtime", i128::from(self.mtime), 136..148),
        ] {
            let slot = &mut header[field];
            if octal_fits(value, slot.len()) {
                put_octal(slot, value);
            } else {
                put_octal(slot, 0);
                pax_record(&mut records, key, value.to_string().as_bytes());
            }
        }

        let mut output = Vec::new();
        if !records.is_empty() {
            let mut pax = base_header(b'x', b"././@PaxHeader", 0);
            for (field, value) in [
                (108..116, 0),
                (116..124, 0),
                (124..136, records.len() as i128),
                (136..148, 0),
            ] {
                put_octal(&mut pax[field], value);
            }
            output.extend_from_slice(&finish_header(pax));
            output.extend_from_slice(&records);
            output.resize(output.len() + padding(records.len() as u64, BLOCKSIZE), 0);
        }
        output.extend_from_slice(&finish_header(header));
        output
    }
}

pub struct TarWriter<W> {
    output: W,
    offset: u64,
    buffer: Vec<u8>,
}

impl<W: Write> TarWriter<W> {
    pub fn new(output: W) -> Self {
        Self {
            output,
            offset: 0,
            buffer: Vec::with_capacity(RECORDSIZE),
        }
    }

    fn write(&mut self, mut data: &[u8]) -> io::Result<()> {
        self.offset += data.len() as u64;
        while self.buffer.len() + data.len() > RECORDSIZE {
            let needed = RECORDSIZE - self.buffer.len();
            self.buffer.extend_from_slice(&data[..needed]);
            self.output.write_all(&self.buffer)?;
            self.buffer.clear();
            data = &data[needed..];
        }
        self.buffer.extend_from_slice(data);
        Ok(())
    }

    pub fn add(&mut self, info: &TarInfo<'_>, source: Option<&mut dyn Read>) -> io::Result<()> {
        self.write(&info.header())?;
        if let Some(source) = source {
            let mut buf = [0; 16 * 1024];
            let mut left = info.size;
            while left != 0 {
                let len = left.min(buf.len() as u64) as usize;
                if source.read(&mut buf[..len])? != len {
                    return Err(io::Error::other("unexpected end of data"));
                }
                self.write(&buf[..len])?;
                left -= len as u64;
            }
            self.write(&[0; BLOCKSIZE][..padding(info.size, BLOCKSIZE)])?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.write(&[0; 2 * BLOCKSIZE])?;
        self.write(&[0; RECORDSIZE][..padding(self.offset, RECORDSIZE)])?;
        self.flush_stream()?;
        Ok(self.output)
    }

    /// The stream is still closed on an exceptional exit from the tar context.
    pub fn abort(mut self) -> io::Result<()> {
        self.flush_stream()
    }

    fn flush_stream(&mut self) -> io::Result<()> {
        self.output.write_all(&self.buffer)?;
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_tar_is_one_record() {
        assert_eq!(
            TarWriter::new(Vec::new()).finish().unwrap(),
            vec![0; RECORDSIZE]
        );
    }

    #[test]
    fn a_short_source_leaves_the_header_without_an_archive_trailer() {
        let mut output = Vec::new();
        let mut tar = TarWriter::new(&mut output);
        let info = TarInfo {
            name: b"item/file",
            size: 10,
            ..TarInfo::default()
        };
        let mut source: &[u8] = b"short";
        assert_eq!(
            tar.add(&info, Some(&mut source)).unwrap_err().to_string(),
            "unexpected end of data"
        );
        tar.abort().unwrap();
        assert_eq!(output, info.header());
    }

    #[test]
    fn pax_records_are_length_prefixed_and_keep_binary_names() {
        let header = TarInfo {
            name: b"item/\xff",
            mtime: -1,
            ..TarInfo::default()
        }
        .header();
        assert_eq!(header.len(), 3 * BLOCKSIZE);
        assert!(header[BLOCKSIZE..]
            .starts_with(b"21 hdrcharset=BINARY\n15 path=item/\xff\n12 mtime=-1\n"));
        assert_eq!(&header[2 * BLOCKSIZE..2 * BLOCKSIZE + 6], b"item/?");
    }
}
