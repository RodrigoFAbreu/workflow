use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    thread,
    time::Duration,
    vec,
};

/// Time between reads when iterating over a tail.
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Reads new lines from a growing file by byte offset.
pub struct Tail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
}

impl Tail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset: 0,
            partial: Vec::new(),
        }
    }

    fn read_new_bytes(&self) -> io::Result<Vec<u8>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        Ok(data)
    }

    /// Returns complete lines and holds back the bytes after the last LF.
    pub fn read_lines(&mut self) -> Vec<String> {
        let Ok(data) = self.read_new_bytes() else {
            return Vec::new();
        };
        if data.is_empty() {
            return Vec::new();
        }
        self.offset += data.len() as u64;
        self.partial.extend(data);
        let mut lines = self.partial.rsplit(|&byte| byte == b'\n');
        let partial = lines.next().unwrap_or_default().to_vec();
        let mut complete: Vec<_> = lines
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        complete.reverse();
        self.partial = partial;
        complete
    }

    /// Returns and clears the final partial line if it contains nonblank bytes.
    pub fn flush(&mut self) -> Vec<String> {
        let partial = std::mem::take(&mut self.partial);
        if partial
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t'..=b'\r'))
        {
            Vec::new()
        } else {
            vec![String::from_utf8_lossy(&partial).into_owned()]
        }
    }
}

/// Polls a tail indefinitely, yielding each complete line.
pub struct TailIter<'a> {
    tail: &'a mut Tail,
    lines: vec::IntoIter<String>,
    polled: bool,
}

impl<'a> IntoIterator for &'a mut Tail {
    type Item = String;
    type IntoIter = TailIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        TailIter {
            tail: self,
            lines: Vec::new().into_iter(),
            polled: false,
        }
    }
}

impl Iterator for TailIter<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        loop {
            if let Some(line) = self.lines.next() {
                return Some(line);
            }
            if self.polled {
                thread::sleep(POLL_INTERVAL);
            }
            self.polled = true;
            self.lines = self.tail.read_lines().into_iter();
        }
    }
}
