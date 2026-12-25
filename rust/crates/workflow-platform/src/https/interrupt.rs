//! Ending a request from another thread.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A switch that ends every request it was given to, now and later. It cannot be reset.
/// Clones are the same switch. Call it from an ordinary thread, not from a signal handler.
#[derive(Clone, Default)]
pub struct Interrupt(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    fired: bool,
    next: u64,
    waiting: Vec<(u64, Box<dyn FnOnce() + Send>)>,
}

impl Interrupt {
    pub fn new() -> Interrupt {
        Interrupt::default()
    }

    /// End the requests that use this switch: a waiting call returns at once with
    /// [`super::ErrorKind::Interrupted`].
    pub fn interrupt(&self) {
        let waiting = {
            let mut state = self.lock();
            state.fired = true;
            std::mem::take(&mut state.waiting)
        };
        // Outside the lock: an action may drop the last use of a connection.
        for (_, action) in waiting {
            action();
        }
    }

    pub fn is_interrupted(&self) -> bool {
        self.lock().fired
    }

    /// Run `action` on an interrupt, until the guard is dropped. `None` if it already happened.
    pub(super) fn on_interrupt(&self, action: impl FnOnce() + Send + 'static) -> Option<Guard> {
        let mut state = self.lock();
        if state.fired {
            return None;
        }
        let id = state.next;
        state.next += 1;
        state.waiting.push((id, Box::new(action)));
        Some(Guard {
            interrupt: self.clone(),
            id,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for Interrupt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Interrupt")
            .field(&self.is_interrupted())
            .finish()
    }
}

pub(super) struct Guard {
    interrupt: Interrupt,
    id: u64,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let removed = {
            let mut state = self.interrupt.lock();
            let at = state.waiting.iter().position(|(id, _)| *id == self.id);
            at.map(|at| state.waiting.swap_remove(at))
        };
        drop(removed);
    }
}
