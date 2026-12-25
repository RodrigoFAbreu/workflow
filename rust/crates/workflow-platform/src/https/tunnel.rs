//! A proxy's answer to `CONNECT`, read as `http.client` reads it (`HTTPConnection._tunnel`): a
//! status line, then lines up to an empty one, whatever they hold.

use std::fmt;

/// As `http.client` limits a line, and the count of the lines after the status line. The empty
/// one at the end counts, so 99 headers fit.
const MAX_LINE: usize = 65536;
const MAX_LINES: usize = 100;

/// An answer that is none. The text holds nothing of what the proxy sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BadAnswer(pub &'static str);

impl fmt::Display for BadAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for BadAnswer {}

#[derive(Debug, Default)]
pub(super) struct TunnelAnswer {
    status: Option<u16>,
    lines: usize,
    /// The line that has not ended yet.
    line: Vec<u8>,
}

impl TunnelAnswer {
    /// Take the next bytes. The status, once the head is over.
    pub fn add(&mut self, bytes: &[u8]) -> Result<Option<u16>, BadAnswer> {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if self.line.len() > MAX_LINE {
                return Err(BadAnswer("the proxy's answer has a line that is too long"));
            }
            if !part.ends_with(b"\n") {
                break;
            }
            let line = std::mem::take(&mut self.line);
            match self.status {
                None => {
                    let status = status(&line);
                    self.status = Some(status.ok_or(BadAnswer("the proxy's answer is not HTTP"))?);
                }
                Some(status) if line == b"\r\n" || line == b"\n" => return Ok(Some(status)),
                Some(_) => self.lines += 1,
            }
            if self.lines >= MAX_LINES {
                return Err(BadAnswer("the proxy's answer has too many headers"));
            }
        }
        Ok(None)
    }
}

fn status(line: &[u8]) -> Option<u16> {
    let line: String = line.iter().copied().map(char::from).collect();
    // Python's `str.split` also splits at the four separators.
    let space = |c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c);
    let mut words = line.split(space).filter(|word| !word.is_empty());
    words
        .next()
        .filter(|version| version.starts_with("HTTP/"))?;
    let status = words.next()?.parse().ok()?;
    (100..=999).contains(&status).then_some(status)
}
