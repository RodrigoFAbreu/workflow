use std::{
    fmt::Display,
    fs::File,
    io::{self, Write},
    os::unix::fs::FileTypeExt,
    time::{Duration, Instant},
};

use workflow_core::sys_access::{pipe_fill, poll, PollFd};

/// Free space that a sink on a pipe leaves for the Controller's own lines on stderr.
pub const PIPE_RESERVE_BYTES: usize = 16 * 1024;
/// The longest wait for the descriptor to accept a write.
pub const WRITE_WAIT: Duration = Duration::from_secs(1);
/// `select.PIPE_BUF`.
const PIPE_BUF: usize = 4096;

/// Where `step --follow` and `run --follow` write the live display: a private copy of stderr.
///
/// A stalled reader must never block the Controller. So each write is small and waits only for a
/// short time, and on a pipe some space always stays free. When that fails, the sink is disabled
/// for good without a word: a note would block too. Any other failure is the caller's, which
/// calls [`FdSink::fail`].
pub struct FdSink {
    file: File,
    fifo: bool,
    wait: Duration,
    disabled: bool,
}

impl FdSink {
    pub fn new(file: File) -> Self {
        Self::with_wait(file, WRITE_WAIT)
    }

    /// A sink with its own longest wait.
    pub fn with_wait(file: File, wait: Duration) -> Self {
        let fifo = file.metadata().is_ok_and(|m| m.file_type().is_fifo());
        Self {
            file,
            fifo,
            wait,
            disabled: false,
        }
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn room(&self, size: usize) -> io::Result<bool> {
        let mut fds = [PollFd::writable(&self.file)];
        let deadline = Instant::now() + self.wait;
        while let Err(e) = poll(
            &mut fds,
            Some(deadline.saturating_duration_since(Instant::now())),
        ) {
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        if !fds[0].has_room() {
            // The write itself reports an error or a closed reader.
            return Ok(fds[0].is_ready());
        }
        if self.fifo {
            let (capacity, unread) = pipe_fill(&self.file)?;
            return Ok(capacity >= unread + size + PIPE_RESERVE_BYTES);
        }
        Ok(true)
    }

    fn write_text(&mut self, text: &str) -> io::Result<()> {
        let line = format!("{text}\n");
        let mut data = line.as_bytes();
        while !data.is_empty() {
            let chunk = &data[..data.len().min(PIPE_BUF)];
            if !self.room(chunk.len())? {
                self.disabled = true;
                return Ok(());
            }
            match self.file.write(chunk) {
                Ok(written) => data = &data[written..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Writes one text and a newline, or nothing once the sink is disabled.
    pub fn write_line(&mut self, text: &str) -> io::Result<()> {
        if self.disabled {
            return Ok(());
        }
        self.write_text(text)
    }

    /// Disables the sink after a failure other than a stall, with one try at a note.
    pub fn fail(&mut self, error: &dyn Display) {
        if !std::mem::replace(&mut self.disabled, true) {
            // A failed note is no failure of the job.
            let _ = self.write_text(&format!(
                "workflow-controller: warning: --follow stopped rendering: {error}"
            ));
        }
    }
}
