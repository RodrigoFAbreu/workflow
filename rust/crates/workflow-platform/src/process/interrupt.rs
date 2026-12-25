//! Where a Ctrl-C is recorded and seen.

use std::cell::Cell;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use workflow_core::sys_access::{self, PollFd};

use super::{Deadline, Error};
use crate::https;

/// The exit status of a command that handled a Ctrl-C, as a shell reports SIGINT.
pub const EXIT_INTERRUPTED: u8 = 130;

/// The pause between two attempts for a lock.
const LOCK_PAUSE: Duration = Duration::from_millis(50);

/// The user pressed Ctrl-C.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("interrupted")
    }
}

impl std::error::Error for Interrupted {}

/// The source of interrupts. It stays on the thread that made it, so only the main thread
/// takes a Ctrl-C. Several signals before a check count as one.
///
/// Every wait begins with one [`check`](Interrupts::check) and makes another one only when a
/// signal arrives.
///
/// ```compile_fail,E0277
/// let interrupts = workflow_platform::process::Interrupts::never();
/// std::thread::spawn(move || interrupts.check());
/// ```
pub struct Interrupts {
    source: Source,
    one_thread: PhantomData<*const ()>,
}

enum Source {
    Never,
    Signal(&'static Installed),
    Checks { made: Cell<u32>, fire: Vec<u32> },
}

/// The read ends of the handler's pipes, and who waits without a descriptor.
struct Installed {
    waits: File,
    watcher: File,
    wakers: Mutex<Wakers>,
}

#[derive(Default)]
struct Wakers {
    watching: bool,
    next: u64,
    waiting: Vec<(u64, Box<dyn FnOnce() + Send>)>,
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

impl Interrupts {
    /// Catch SIGINT from now on. When SIGINT does not have its default action, as in a
    /// background job of a script, it stays as it is and the source never fires. For the main
    /// thread, once: a second call is an error.
    pub fn install() -> io::Result<Interrupts> {
        let (waits, wake_waits) = sys_access::pipe()?;
        let (watcher, wake_watcher) = sys_access::pipe()?;
        let mut first = false;
        let installed = INSTALLED.get_or_init(|| {
            first = true;
            Installed {
                waits: waits.into(),
                watcher: watcher.into(),
                wakers: Mutex::default(),
            }
        });
        if !first {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the SIGINT handler is already installed",
            ));
        }
        let caught = sys_access::catch_sigint([wake_waits, wake_watcher])?;
        Ok(Interrupts::from(if caught {
            Source::Signal(installed)
        } else {
            Source::Never
        }))
    }

    /// A source that never fires.
    pub fn never() -> Interrupts {
        Interrupts::from(Source::Never)
    }

    /// A source for tests: it fires at these checks, counted from 1, and at no signal.
    pub fn at_checks(fire: &[u32]) -> Interrupts {
        Interrupts::from(Source::Checks {
            made: Cell::new(0),
            fire: fire.to_vec(),
        })
    }

    fn from(source: Source) -> Interrupts {
        Interrupts {
            source,
            one_thread: PhantomData,
        }
    }

    /// Take a pending Ctrl-C.
    pub fn check(&self) -> Result<(), Interrupted> {
        let fired = match &self.source {
            Source::Never => false,
            Source::Checks { made, fire } => {
                made.set(made.get() + 1);
                fire.contains(&made.get())
            }
            Source::Signal(installed) => {
                // The pipe first: a signal in between leaves a byte and wakes a wait for
                // nothing. The other way round it would leave a flag that wakes no wait.
                empty(&installed.waits);
                sys_access::interrupt_flag().swap(false, Ordering::SeqCst)
            }
        };
        if fired {
            Err(Interrupted)
        } else {
            Ok(())
        }
    }

    /// The first check of a wait for a child, for the test source only. A real signal is seen
    /// through the pipe, together with a child that has ended already, which counts first.
    pub(super) fn check_scripted(&self) -> Result<(), Interrupted> {
        match self.source {
            Source::Checks { .. } => self.check(),
            _ => Ok(()),
        }
    }

    /// Wait for `timeout`.
    pub fn sleep(&self, timeout: Duration) -> Result<(), Interrupted> {
        self.check()?;
        let deadline = Deadline::after(Some(timeout));
        while !deadline.passed() {
            match self.poll(&mut [], deadline.left()) {
                Ok(false) => {}
                Ok(true) => self.check()?,
                Err(_) => {
                    // No memory for the call: sleep without it, in short steps.
                    thread::sleep(deadline.left().unwrap_or_default().min(LOCK_PAUSE));
                    self.check()?;
                }
            }
        }
        Ok(())
    }

    /// Wait until one of `fds` is ready, then `true`, or until `timeout`, then `false`. A ready
    /// descriptor wins over a Ctrl-C that arrives with it; the next check sees that one.
    pub fn wait(&self, fds: &mut [PollFd<'_>], timeout: Option<Duration>) -> Result<bool, Error> {
        self.check()?;
        let deadline = Deadline::after(timeout);
        loop {
            let signalled = self.poll(fds, deadline.left())?;
            if fds.iter().any(PollFd::is_ready) {
                return Ok(true);
            }
            if signalled {
                self.check()?;
            }
            if deadline.passed() {
                return Ok(false);
            }
        }
    }

    /// Take a lock that others may hold: `attempt` must not block and gives `None` while it is
    /// taken. A free lock is taken without a check.
    pub fn lock<T, E: From<Interrupted>>(
        &self,
        mut attempt: impl FnMut() -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        loop {
            if let Some(lock) = attempt()? {
                return Ok(lock);
            }
            self.sleep(LOCK_PAUSE)?;
        }
    }

    /// Call `wake` on another thread at a Ctrl-C, until the result is dropped: for a wait that
    /// has no descriptor. `wake` is only a hint; the waiter then calls
    /// [`check`](Interrupts::check), which takes the Ctrl-C.
    pub fn on_interrupt(&self, wake: impl FnOnce() + Send + 'static) -> Result<Waker, Error> {
        let waker = match self.source {
            Source::Signal(installed) => installed.register(Box::new(wake))?,
            _ => Waker(None),
        };
        // After the registration, so that a signal just before it is not lost.
        self.check()?;
        Ok(waker)
    }

    /// Run `call`, a request and the reading of its body, with a new switch that a Ctrl-C
    /// turns. A request that ended first counts, and the next check sees the Ctrl-C.
    pub fn request<T>(
        &self,
        call: impl FnOnce(https::Interrupt) -> Result<T, https::Error>,
    ) -> Result<Result<T, https::Error>, Error> {
        let switch = https::Interrupt::new();
        let turn = switch.clone();
        let _waker = self.on_interrupt(move || turn.interrupt())?;
        match call(switch) {
            Err(e) if e.kind() == https::ErrorKind::Interrupted => {
                // Taken here, whatever the flag says: the request did not finish.
                let _ = self.check();
                Err(Error::Interrupted)
            }
            result => Ok(result),
        }
    }

    /// One `poll` of `fds` and the handler's pipe. `true` when the pipe has a byte, which may
    /// be left from a Ctrl-C that was taken already.
    pub(super) fn poll(
        &self,
        fds: &mut [PollFd<'_>],
        timeout: Option<Duration>,
    ) -> io::Result<bool> {
        let mut all = fds.to_vec();
        if let Source::Signal(installed) = self.source {
            all.push(PollFd::readable(&installed.waits));
        }
        match sys_access::poll(&mut all, timeout) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
            // The call wrote nothing: nothing is ready, and the caller polls again.
            Err(_) => return Ok(false),
            Ok(()) => {}
        }
        fds.copy_from_slice(&all[..fds.len()]);
        Ok(all[fds.len()..].iter().any(PollFd::is_ready))
    }
}

impl Installed {
    fn register(&'static self, wake: Box<dyn FnOnce() + Send>) -> io::Result<Waker> {
        let mut wakers = self.lock();
        if !wakers.watching {
            thread::Builder::new()
                .name("interrupt-watcher".into())
                .spawn(move || self.watch())?;
            wakers.watching = true;
        }
        let id = wakers.next;
        wakers.next += 1;
        wakers.waiting.push((id, wake));
        Ok(Waker(Some((self, id))))
    }

    fn watch(&self) {
        loop {
            match sys_access::poll(&mut [PollFd::readable(&self.watcher)], None) {
                Err(e) if e.kind() != io::ErrorKind::Interrupted => thread::sleep(LOCK_PAUSE),
                _ => {}
            }
            empty(&self.watcher);
            let due = {
                // The flag is read under the lock: a wait that registers after its Ctrl-C was
                // taken is not woken by that one.
                let mut wakers = self.lock();
                if sys_access::interrupt_flag().load(Ordering::SeqCst) {
                    std::mem::take(&mut wakers.waiting)
                } else {
                    Vec::new()
                }
            };
            for (_, wake) in due {
                // A panic must not end the only watcher.
                let _ = catch_unwind(AssertUnwindSafe(wake));
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Wakers> {
        self.wakers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Keeps a waker of [`Interrupts::on_interrupt`] registered.
#[must_use = "dropping it removes the waker"]
pub struct Waker(Option<(&'static Installed, u64)>);

impl Drop for Waker {
    fn drop(&mut self) {
        if let Some((installed, own)) = self.0 {
            let removed = {
                let mut wakers = installed.lock();
                let at = wakers.waiting.iter().position(|(id, _)| *id == own);
                at.map(|at| wakers.waiting.swap_remove(at))
            };
            // Outside the lock: what the waker owns may do anything when dropped.
            drop(removed);
        }
    }
}

/// Read a non-blocking pipe until it is empty.
fn empty(mut pipe: &File) {
    let mut bytes = [0; 64];
    loop {
        match pipe.read(&mut bytes) {
            Ok(n) if n > 0 => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => return,
        }
    }
}

/// End the process for an interrupt that no command handled, so that its parent sees SIGINT.
/// Only `main` calls it, after everything else was dropped: no destructor runs any more.
pub fn end_unhandled() -> ! {
    let _ = io::stdout().flush();
    let _ = sys_access::end_by_sigint();
    // SIGINT is blocked.
    std::process::exit(EXIT_INTERRUPTED.into())
}
