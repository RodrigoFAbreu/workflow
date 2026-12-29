//! What sees an effect on the host while a probe runs.

use std::cell::RefCell;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, path_text, read_bytes};

use crate::sandbox_probe::{check_listeners, own_network};

/// A Unix socket and a TCP port on which the host listens. The sandbox must reach neither.
///
/// The kernel keeps a connection until it is accepted, so to accept them when they are asked for
/// misses none.
pub(super) struct Listeners {
    unix: UnixListener,
    tcp: TcpListener,
    pub(super) port: u16,
    /// The network that both are in.
    pub(super) network: String,
    hits: RefCell<Vec<&'static str>>,
}

impl Listeners {
    pub(super) fn open(socket: &Path) -> Result<Listeners, WorkflowError> {
        let opened = || {
            let unix = UnixListener::bind(socket)?;
            let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            check_listeners(&tcp, &unix, socket)?;
            unix.set_nonblocking(true)?;
            tcp.set_nonblocking(true)?;
            Ok(Listeners {
                unix,
                port: tcp.local_addr()?.port(),
                tcp,
                network: own_network()?,
                hits: RefCell::default(),
            })
        };
        opened().map_err(|error: io::Error| oserror(&error, None, None))
    }

    /// The listeners that were reached so far, once for each connection.
    pub(super) fn hits(&self) -> Vec<&'static str> {
        let mut hits = self.hits.borrow_mut();
        let unix = connections(|| self.unix.accept().map(drop));
        hits.extend(std::iter::repeat_n("unix", unix));
        let tcp = connections(|| self.tcp.accept().map(drop));
        hits.extend(std::iter::repeat_n("tcp", tcp));
        hits.clone()
    }
}

/// How many connections wait. One that cannot be accepted was one, too, and ends the count, as the
/// error may last.
fn connections(mut accept: impl FnMut() -> io::Result<()>) -> usize {
    let mut count = 0;
    loop {
        match accept() {
            Ok(()) => count += 1,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return count,
            Err(_) => return count + 1,
        }
    }
}

/// How long the end of a watch waits for its thread, which a file can hold up.
const END_WAIT: Duration = Duration::from_secs(2);

/// Reads the tracked files again and again, so that a change that is undone before the end is seen.
pub(super) struct Watcher {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    /// The names of the files.
    names: String,
    thread: Option<JoinHandle<()>>,
    /// Closed when the thread ends.
    ended: Receiver<()>,
}

impl Watcher {
    pub(super) fn start(
        paths: Vec<PathBuf>,
        original: &'static [u8],
    ) -> Result<Self, WorkflowError> {
        let names: Vec<String> = paths.iter().map(|path| path_text(path)).collect();
        let names = names.join(", ");
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let seen = Arc::<Mutex<Vec<String>>>::default();
        let noted = Arc::clone(&seen);
        let note = move |line: String| {
            let mut noted = noted.lock().unwrap_or_else(PoisonError::into_inner);
            noted.push(line);
        };
        let (running, ended) = channel::<()>();
        let poll = move || {
            let _running = running;
            while !stopped.load(Ordering::Acquire) {
                for path in &paths {
                    match read_bytes(path) {
                        Ok(data) if data == original => {}
                        Ok(_) => note(format!("{} differs", path_text(path))),
                        Err(error) => {
                            let error = error.exception(path);
                            note(format!("{}: {}", path_text(path), error.message()));
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let thread = std::thread::Builder::new().spawn(poll);
        let thread =
            thread.map_err(|_| WorkflowError::builtin("RuntimeError", "can't start new thread"))?;
        Ok(Watcher {
            stop,
            seen,
            names,
            thread: Some(thread),
            ended,
        })
    }

    /// Ends the watch: what it saw, and that it did not end when a file holds it up.
    pub(super) fn finish(mut self) -> Vec<String> {
        self.end()
    }

    fn end(&mut self) -> Vec<String> {
        self.stop.store(true, Ordering::Release);
        let Some(thread) = self.thread.take() else {
            return Vec::new();
        };
        let is_held_up = self.ended.recv_timeout(END_WAIT) == Err(RecvTimeoutError::Timeout);
        if !is_held_up && thread.join().is_err() {
            return vec!["the watch of the tracked files ended early".to_owned()];
        }
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let mut seen = seen.clone();
        if is_held_up {
            let names = &self.names;
            seen.push(format!(
                "the watcher of {names} did not end, so it could not tell"
            ));
        }
        seen
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    use std::os::unix::net::UnixStream;

    const ORIGINAL: &[u8] = b"original";

    fn folder() -> PathBuf {
        workflow_core::temp::make_dir_in(Path::new("/tmp"), "wct-").unwrap()
    }

    #[test]
    fn each_connection_is_a_hit_also_one_that_is_closed_again() {
        let folder = folder();
        let socket = folder.join("host.sock");
        let host = Listeners::open(&socket).unwrap();
        assert!(host.hits().is_empty());
        drop(TcpStream::connect((Ipv4Addr::LOCALHOST, host.port)).unwrap());
        assert_eq!(host.hits(), ["tcp"]);
        drop(UnixStream::connect(&socket).unwrap());
        let _open = UnixStream::connect(&socket).unwrap();
        assert_eq!(host.hits(), ["tcp", "unix", "unix"]);
        assert_eq!(host.hits().len(), 3);
        assert_eq!(Listeners::open(&socket).err().unwrap().class(), "OSError");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_error_that_lasts_is_counted_once() {
        let mut waiting = 2;
        let accept = || {
            waiting -= 1;
            if waiting < 0 {
                return Err(io::Error::from_raw_os_error(24));
            }
            Ok(())
        };
        assert_eq!(connections(accept), 3);
        assert_eq!(connections(|| Err(ErrorKind::WouldBlock.into())), 0);
    }

    #[test]
    fn a_file_that_holds_up_the_watch_does_not_hold_up_its_end() {
        let folder = folder();
        let (first, fifo) = (folder.join("first"), folder.join("fifo"));
        std::fs::write(&first, "changed").unwrap();
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        let watcher = Watcher::start(vec![first.clone(), fifo.clone()], ORIGINAL).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let (done, waited) = channel();
        std::thread::spawn(move || done.send(watcher.finish()));
        let seen = waited.recv_timeout(Duration::from_secs(20));
        // Lets the thread go on, whatever came of it.
        drop(std::fs::write(&fifo, ""));
        let (first, fifo) = (first.display(), fifo.display());
        let not_ended = format!("the watcher of {first}, {fifo} did not end, so it could not tell");
        assert_eq!(seen.unwrap(), [format!("{first} differs"), not_ended]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_change_that_is_undone_is_seen() {
        let folder = folder();
        let path = folder.join("tracked");
        std::fs::write(&path, ORIGINAL).unwrap();
        let pause = || std::thread::sleep(Duration::from_millis(100));
        let watch = || Watcher::start(vec![path.clone()], ORIGINAL).unwrap();
        let watcher = watch();
        pause();
        assert!(watcher.finish().is_empty());
        let watcher = watch();
        std::fs::write(folder.join("other"), "changed").unwrap();
        std::fs::rename(folder.join("other"), &path).unwrap();
        pause();
        std::fs::write(folder.join("other"), ORIGINAL).unwrap();
        std::fs::rename(folder.join("other"), &path).unwrap();
        let seen = watcher.finish();
        assert_eq!(seen[0], format!("{} differs", path.display()));
        std::fs::remove_file(&path).unwrap();
        let watcher = watch();
        pause();
        assert!(watcher.finish()[0].contains("No such file or directory"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
