use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

use crate::git::{start_thread, PipeThread};
use crate::pyfmt::py_strip;

pub(super) struct SystemZstd;

impl SystemZstd {
    pub(super) fn compress(program: &OsStr, output: File) -> io::Result<Process> {
        Process::spawn(
            Command::new(program)
                .args(["-q", "-T1", "-c"])
                .stdin(Stdio::piped())
                .stdout(output),
        )
    }

    pub(super) fn decompress(program: &OsStr, input: File) -> io::Result<Process> {
        Process::spawn(
            Command::new(program)
                .arg("-dc")
                .stdin(input)
                .stdout(Stdio::piped()),
        )
    }
}

pub(super) struct Process {
    child: Child,
    stderr_reader: Option<PipeThread<ChildStderr, io::Result<Vec<u8>>>>,
}

impl Process {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        let stderr_reader = PipeThread::new(&start_thread, |mut stderr: ChildStderr| {
            let mut output = Vec::new();
            stderr.read_to_end(&mut output)?;
            Ok(output)
        })?;
        let mut child = command.stderr(Stdio::piped()).spawn()?;
        stderr_reader.send(child.stderr.take().expect("piped stderr"));
        Ok(Self {
            child,
            stderr_reader: Some(stderr_reader),
        })
    }

    pub(super) fn stdin(&mut self) -> ChildStdin {
        self.child.stdin.take().expect("piped stdin")
    }

    pub(super) fn stdout(&mut self) -> ChildStdout {
        self.child.stdout.take().expect("piped stdout")
    }

    pub(super) fn kill(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        Ok(())
    }

    pub(super) fn wait(&mut self) -> io::Result<i32> {
        let status = self.child.wait()?;
        Ok(status
            .code()
            .unwrap_or_else(|| -status.signal().unwrap_or(1)))
    }

    pub(super) fn stderr(&mut self) -> String {
        let output = self
            .stderr_reader
            .take()
            .and_then(|thread| thread.join())
            .and_then(Result::ok);
        stderr_text(output.as_deref())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.kill();
        drop(self.child.stdin.take());
        drop(self.child.stdout.take());
        let _ = self.wait();
        // An inherited stderr writer can outlive the child. Diagnostics are not
        // needed on this path, so detach the reader rather than wait for EOF.
        drop(self.stderr_reader.take());
    }
}

pub(crate) fn stderr_text(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(String::new, |bytes| {
        py_strip(&String::from_utf8_lossy(bytes))
            .chars()
            .take(200)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn cleanup_does_not_wait_for_inherited_stderr() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 3 & exit 0"]);
            let mut process = Process::spawn(&mut command).unwrap();
            process.wait().unwrap();
            drop(process);
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }
}
