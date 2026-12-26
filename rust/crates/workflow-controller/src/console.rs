//! Stderr as Python has it: a line that is lost stops nobody.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static LOST: AtomicBool = AtomicBool::new(false);

/// Stderr, which remembers that something could not be written.
pub(crate) struct Stderr;

impl Write for Stderr {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let done = io::stderr().write_all(bytes);
        if done.is_err() {
            LOST.store(true, Ordering::Relaxed);
        }
        done.map(|()| bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
