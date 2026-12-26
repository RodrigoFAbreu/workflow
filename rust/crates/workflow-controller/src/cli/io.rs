//! What the command line writes, as Python's `print` does it.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::os_args;

use crate::console::Stderr;
use crate::value::{dumps_with, DumpOptions, Value};

/// Writes the last words of a command to stderr. Losing them shows in the exit code.
pub(super) fn error_text(text: &str) {
    let _ = Stderr.write_all(os_args::escaped(text).as_bytes());
}

pub(super) fn error_line(text: &str) {
    error_text(&format!("{text}\n"));
}

/// The variables whose text a command may print.
const VARIABLES: [&str; 8] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "WORKFLOW_CONTROLLER_HOME",
    "WORKFLOW_CONTROLLER_SETTINGS",
    "SIGNALHUB_CONFIG_DIR",
    "SIGNALHUB_API_KEY_FILE",
    "PATH",
];

/// Stdout. A byte of an argument or a variable that is not UTF-8 is written back to it as it was, as
/// Python does in the C locale and in C.UTF-8.
pub(super) struct Output {
    /// Each spelling such text has here, with its bytes.
    raw: Vec<(String, Vec<u8>)>,
    failed: Option<std::io::Error>,
}

impl Output {
    pub(super) fn new(argv: &[OsString]) -> Self {
        let variables = VARIABLES.into_iter().filter_map(std::env::var_os);
        let given = argv.iter().cloned().chain(variables);
        let mut raw = Vec::new();
        for text in given.filter(|text| text.to_str().is_none()) {
            raw.push((os_args::encode(&text), text.as_bytes().to_vec()));
            let parts = text.as_bytes().split(|b| matches!(*b, b'/' | b':' | b'='));
            for part in parts.filter(|part| std::str::from_utf8(part).is_err()) {
                let spelt = os_args::escaped(&os_args::encode(OsStr::from_bytes(part)));
                raw.push((spelt, part.to_vec()));
            }
        }
        // The longest first, so that none is cut by another.
        raw.sort_by_key(|(spelt, _)| std::cmp::Reverse(spelt.len()));
        Output { raw, failed: None }
    }

    /// Bytes as they are. A failure is told at the end ([`Output::flush_failure`]).
    fn put(&mut self, bytes: &[u8]) {
        let mut out = std::io::stdout().lock();
        if let Err(error) = out.write_all(bytes).and_then(|()| out.flush()) {
            self.failed.get_or_insert(error);
        }
    }

    /// `print(text, end="")`
    pub(super) fn write(&mut self, text: &str) {
        let mut bytes = text.as_bytes().to_vec();
        for (spelt, original) in &self.raw {
            bytes = replaced(&bytes, spelt.as_bytes(), original);
        }
        self.put(&bytes);
    }

    pub(super) fn line(&mut self, text: &str) {
        self.write(&format!("{text}\n"));
    }

    /// `print(json.dumps(value, ...))`, in which such a byte is a surrogate of its own.
    pub(super) fn json(&mut self, value: &Value, how: &DumpOptions) -> Result<(), WorkflowError> {
        let mut bytes = (dumps_with(value, how)? + "\n").into_bytes();
        for (spelt, _) in &self.raw {
            let doubled = spelt.replace('\\', "\\\\");
            bytes = replaced(&bytes, doubled.as_bytes(), spelt.as_bytes());
        }
        self.put(&bytes);
        Ok(())
    }

    /// Why the last write failed, when one did.
    pub(super) fn failure(&self) -> Option<std::io::Error> {
        let error = self.failed.as_ref()?;
        Some(match error.raw_os_error() {
            Some(errno) => std::io::Error::from_raw_os_error(errno),
            None => error.kind().into(),
        })
    }

    /// Nobody reads stdout any more, and that is no failure of the command.
    pub(super) fn forget_failure(&mut self) {
        self.failed = None;
    }

    /// What Python says when it cannot flush stdout at exit.
    pub(super) fn flush_failure(&self) -> Option<String> {
        let error = self.failed.as_ref()?;
        let shown = error.to_string();
        let cause = shown.split(" (os error").next().unwrap_or_default();
        let is_pipe = error.kind() == std::io::ErrorKind::BrokenPipe;
        let class = if is_pipe {
            "BrokenPipeError"
        } else {
            "OSError"
        };
        let errno = error.raw_os_error().unwrap_or(0);
        Some(format!(
            "Exception ignored while flushing sys.stdout:\n{class}: [Errno {errno}] {cause}\n"
        ))
    }
}

/// The lines of a command that writes them itself.
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match std::str::from_utf8(bytes) {
            Ok(text) => Output::write(self, text),
            Err(_) => self.put(bytes),
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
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
