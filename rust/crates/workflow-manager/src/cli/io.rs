//! What the command line writes, as Python's `print` does it.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::os_args;
use workflow_core::pyfmt::os::oserror;

use crate::source::print_stderr;

/// Writes the last words of a command to stderr. Losing them shows in the exit status.
pub(super) fn error_text(text: &str) {
    let _ = print_stderr(&os_args::escaped(text));
}

pub(super) fn error_line(text: &str) {
    error_text(&format!("{text}\n"));
}

/// A line on stderr while the command still works. When it cannot be written the command stops.
pub(super) fn note(text: &str) -> Result<(), WorkflowError> {
    print_stderr(&os_args::escaped(&format!("{text}\n")))
}

/// Stdout. Python writes a byte of an argument or a variable that is not UTF-8 back to it as it
/// was.
pub(super) struct Output {
    /// Each spelling such text has here, with its bytes.
    raw: Vec<(String, Vec<u8>)>,
    failed: Option<std::io::Error>,
}

impl Output {
    /// `given` is what the user gave of what is printed: the arguments, and variables with a path.
    pub(super) fn new(given: &[OsString]) -> Self {
        let mut raw = Vec::new();
        for argument in given.iter().filter(|a| a.to_str().is_none()) {
            raw.push((os_args::encode(argument), argument.as_bytes().to_vec()));
            for part in argument.as_bytes().split(|b| *b == b'/') {
                if std::str::from_utf8(part).is_err() {
                    let spelt =
                        os_args::escaped(&os_args::encode(std::ffi::OsStr::from_bytes(part)));
                    raw.push((spelt, part.to_vec()));
                }
            }
        }
        // As `shell_quoted` spells them inside its quotes.
        let quoted: Vec<_> = raw
            .iter()
            .filter(|(spelt, _)| spelt.contains('\''))
            .map(|(spelt, bytes)| {
                let apostrophe = b"'\"'\"'";
                (
                    spelt.replace('\'', "'\"'\"'"),
                    replaced(bytes, b"'", apostrophe),
                )
            })
            .collect();
        raw.extend(quoted);
        // The longest first, so that none is cut by another.
        raw.sort_by_key(|(spelt, _)| std::cmp::Reverse(spelt.len()));
        Output { raw, failed: None }
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), WorkflowError> {
        let mut out = std::io::stdout().lock();
        out.write_all(bytes)
            .and_then(|()| out.flush())
            .map_err(|error| {
                let raised = oserror(&error, None, None);
                self.failed.get_or_insert(error);
                raised
            })
    }

    fn bytes(&self, text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        for (spelt, original) in &self.raw {
            bytes = replaced(&bytes, spelt.as_bytes(), original);
        }
        bytes
    }

    /// `print(text, end="")`. A failure is told at the end ([`Output::flush_failure`]).
    pub(super) fn write(&mut self, text: &str) {
        let _ = self.put(&self.bytes(text));
    }

    /// `print(text, flush=True)`, which raises at once.
    pub(super) fn flushed_line(&mut self, text: &str) -> Result<(), WorkflowError> {
        self.put(&self.bytes(&format!("{text}\n")))
    }

    /// Fails like [`Output::flushed_line`] when anything written before was lost.
    pub(super) fn refuse_lost(&self) -> Result<(), WorkflowError> {
        match &self.failed {
            Some(error) => Err(oserror(error, None, None)),
            None => Ok(()),
        }
    }

    pub(super) fn line(&mut self, text: &str) {
        self.write(&format!("{text}\n"));
    }

    pub(super) fn lines(&mut self, lines: &[String]) {
        for line in lines {
            self.line(line);
        }
    }

    /// A JSON document, which spells such a byte as Python's `json.dumps` does.
    pub(super) fn document(&mut self, text: &str) {
        let _ = self.put(text.as_bytes());
    }

    /// What Python says when it cannot flush stdout at exit.
    pub(super) fn flush_failure(&self) -> Option<String> {
        let error = self.failed.as_ref()?;
        let shown = error.to_string();
        let cause = shown.split(" (os error").next().unwrap_or_default();
        let (class, errno) = match error.raw_os_error() {
            Some(errno) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                ("BrokenPipeError", errno)
            }
            errno => ("OSError", errno.unwrap_or(0)),
        };
        Some(format!(
            "Exception ignored while flushing sys.stdout:\n{class}: [Errno {errno}] {cause}\n"
        ))
    }
}

fn replaced(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if !from.is_empty() && text[at..].starts_with(from) {
            out.extend_from_slice(to);
            at += from.len();
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    out
}
