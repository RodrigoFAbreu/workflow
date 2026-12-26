//! The one notifier of the process. Without one, everything here does nothing.

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError, RwLock};

use workflow_platform::process::Interrupts;

use super::{build_event, Event, Notifier, Occurrence};

static INSTALLED: RwLock<Option<Arc<Notifier>>> = RwLock::new(None);

fn replace(notifier: Option<Arc<Notifier>>) {
    *INSTALLED.write().unwrap_or_else(PoisonError::into_inner) = notifier;
}

/// Make `notifier` the one of the process.
pub fn install(notifier: Notifier) -> Arc<Notifier> {
    let notifier = Arc::new(notifier);
    replace(Some(Arc::clone(&notifier)));
    notifier
}

pub fn uninstall() {
    replace(None);
}

pub fn installed() -> Option<Arc<Notifier>> {
    INSTALLED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// [`Notifier::emit`] on the installed notifier.
pub fn emit(event: Event, run_id: Option<&str>, recovered: bool) {
    if let Some(notifier) = installed() {
        notifier.emit(event, run_id, recovered);
    }
}

/// [`Notifier::flush`] on the installed notifier; true without one.
pub fn flush(timeout: Option<f64>, interrupted: bool, interrupts: &Interrupts) -> bool {
    installed().is_none_or(|notifier| notifier.flush(timeout, interrupted, interrupts))
}

/// [`Notifier::note_run_opened`] on the installed notifier.
pub fn note_run_opened(run_id: &str) -> bool {
    installed().is_some_and(|notifier| notifier.note_run_opened(run_id))
}

/// Build an event with the settings of the installed notifier and queue it: the one entry of the
/// callers. An event that cannot be built is dropped without a line.
pub fn send(event_type: &str, what: &Occurrence<'_>, run_id: Option<&str>, recovered: bool) {
    let Some(notifier) = installed() else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(event) = build_event(event_type, what, notifier.config().events.as_ref()) {
            notifier.emit(event, run_id, recovered);
        }
    }));
}

/// [`Notifier::counts`] of the installed notifier.
pub fn summary() -> Vec<(&'static str, usize)> {
    installed().map_or_else(Vec::new, |notifier| notifier.counts())
}

/// Write the warnings about the credentials to `out`, once per notifier.
pub fn warn_once(notifier: &Notifier, out: &mut dyn Write) {
    let warnings = &notifier.credentials().warnings;
    if warnings.is_empty() || notifier.warned.swap(true, Ordering::Relaxed) {
        return;
    }
    for text in warnings {
        let _ = writeln!(out, "workflow-controller: warning: {text}").and_then(|()| out.flush());
    }
}
