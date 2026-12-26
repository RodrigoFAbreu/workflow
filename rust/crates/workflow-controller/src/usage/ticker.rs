//! Renews a reservation in a background thread.

use std::{
    any::Any,
    io,
    panic::{self, AssertUnwindSafe},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread::{self, ThreadId},
    time::Duration,
};

use crate::runtime::Raised;

pub(crate) enum RenewalFailure<'a> {
    Error(&'a Raised),
    Panic(&'a (dyn Any + Send)),
}

type Renew = dyn Fn() -> Result<(), Raised> + Send + Sync;
type OnError = dyn Fn(RenewalFailure<'_>) + Send + Sync;

#[derive(Default)]
struct State {
    stopped: bool,
    running: Option<Running>,
}

struct Running {
    thread: ThreadId,
    completion: mpsc::Receiver<()>,
}

/// Calls renew after each interval until stopped.
pub(crate) struct RenewalTicker {
    state: Arc<(Mutex<State>, Condvar)>,
    renew: Arc<Renew>,
    on_error: Option<Arc<OnError>>,
    interval: Duration,
    join_timeout: Duration,
}

impl RenewalTicker {
    pub(crate) fn new<T>(
        renew: impl Fn() -> Result<T, Raised> + Send + Sync + 'static,
        interval: Duration,
        on_error: Option<Arc<OnError>>,
        join_timeout: Duration,
    ) -> Self {
        Self {
            state: Arc::default(),
            renew: Arc::new(move || renew().map(|_| ())),
            on_error,
            interval,
            join_timeout,
        }
    }

    /// Starts the thread once.
    pub(crate) fn start(&self) -> io::Result<()> {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.stopped || state.running.is_some() {
            return Ok(());
        }
        let (finished, completion) = mpsc::channel();
        let shared = Arc::clone(&self.state);
        let renew = Arc::clone(&self.renew);
        let on_error = self.on_error.clone();
        let interval = self.interval;
        let thread = thread::Builder::new()
            .name("usage-renewal".into())
            .spawn(move || {
                let _finished = finished;
                run(shared, renew, on_error, interval);
            })?;
        state.running = Some(Running {
            thread: thread.thread().id(),
            completion,
        });
        Ok(())
    }

    /// Wakes the thread and bounds the wait for any active callback.
    pub(crate) fn stop(&self) {
        let running = {
            let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            state.stopped = true;
            self.state.1.notify_all();
            state.running.take()
        };
        if let Some(Running { thread, completion }) = running {
            if thread != thread::current().id() {
                // The worker closes the channel when the loop and callbacks finish.
                let _ = completion.recv_timeout(self.join_timeout);
            }
        }
    }
}

fn run(
    shared: Arc<(Mutex<State>, Condvar)>,
    renew: Arc<Renew>,
    on_error: Option<Arc<OnError>>,
    interval: Duration,
) {
    let (state, wake) = &*shared;
    loop {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = wake
            .wait_timeout_while(guard, interval, |state| !state.stopped)
            .unwrap_or_else(|e| e.into_inner());
        if guard.stopped {
            return;
        }
        drop(guard);
        match panic::catch_unwind(AssertUnwindSafe(|| renew())) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => report(on_error.as_deref(), RenewalFailure::Error(&error)),
            Err(payload) => {
                report(on_error.as_deref(), RenewalFailure::Panic(payload.as_ref()));
                discard_panic(payload);
            }
        }
    }
}

fn report(callback: Option<&OnError>, error: RenewalFailure<'_>) {
    if let Some(callback) = callback {
        if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| callback(error))) {
            discard_panic(payload);
        }
    }
}

fn discard_panic(payload: Box<dyn Any + Send>) {
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        // A panic payload can itself panic when dropped.
        std::mem::forget(payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Weak,
    };
    use workflow_core::errors::WorkflowError;

    const WAIT: Duration = Duration::from_millis(150);
    const INTERVAL: Duration = Duration::from_millis(1);

    #[test]
    fn stop_wakes_a_long_wait_and_is_idempotent() {
        let (called, calls) = mpsc::channel();
        let ticker = RenewalTicker::new(
            move || Ok(called.send(())),
            Duration::from_secs(60),
            None,
            WAIT,
        );
        ticker.start().unwrap();
        let thread = ticker
            .state
            .0
            .lock()
            .unwrap()
            .running
            .as_ref()
            .unwrap()
            .thread;
        ticker.start().unwrap();
        assert_eq!(
            ticker
                .state
                .0
                .lock()
                .unwrap()
                .running
                .as_ref()
                .unwrap()
                .thread,
            thread
        );
        ticker.stop();
        ticker.stop();
        ticker.start().unwrap();
        assert!(ticker.state.0.lock().unwrap().running.is_none());
        assert_eq!(calls.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(Arc::strong_count(&ticker.state), 1);
    }

    #[test]
    fn stop_before_start_is_safe() {
        let ticker = RenewalTicker::new(|| Ok(()), INTERVAL, None, WAIT);
        ticker.stop();
        ticker.start().unwrap();
        assert!(ticker.state.0.lock().unwrap().running.is_none());
    }

    #[test]
    fn errors_and_panics_are_reported_and_the_thread_can_stop_itself() {
        let (messages, received) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let ticker = Arc::new_cyclic(|this: &Weak<RenewalTicker>| {
            let this = this.clone();
            let calls = AtomicUsize::new(0);
            RenewalTicker::new(
                move || match calls.fetch_add(1, Ordering::Relaxed) {
                    0 => Err(WorkflowError::builtin("ValueError", "renew failed").into()),
                    1 => panic!("renew panicked"),
                    2 => {
                        this.upgrade().unwrap().stop();
                        done.send(()).unwrap();
                        Ok(())
                    }
                    _ => panic!("called after stop"),
                },
                INTERVAL,
                Some(Arc::new(move |failure| {
                    let failure = match failure {
                        RenewalFailure::Error(error) => error.to_string(),
                        RenewalFailure::Panic(payload) => {
                            payload.downcast_ref::<&str>().unwrap().to_string()
                        }
                    };
                    messages.send(failure).unwrap();
                    panic!("reporter panicked");
                })),
                WAIT,
            )
        });
        ticker.start().unwrap();
        finished.recv_timeout(WAIT).unwrap();
        assert_eq!(received.try_recv().unwrap(), "renew failed");
        assert_eq!(received.try_recv().unwrap(), "renew panicked");
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
        ticker.stop();
    }

    #[test]
    fn stop_times_out_while_renew_is_running() {
        let (entered, active) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let ticker = Arc::new(RenewalTicker::new(
            move || {
                entered.send(()).unwrap();
                blocked.lock().unwrap().recv_timeout(WAIT).unwrap();
                done.send(()).unwrap();
                Ok(())
            },
            INTERVAL,
            None,
            Duration::from_millis(5),
        ));
        ticker.start().unwrap();
        active.recv_timeout(WAIT).unwrap();
        let stopping = Arc::clone(&ticker);
        let (stopped, returned) = mpsc::channel();
        let stop = thread::spawn(move || {
            stopping.stop();
            stopped.send(()).unwrap();
        });
        returned.recv_timeout(WAIT).unwrap();
        assert_eq!(finished.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).unwrap();
        finished.recv_timeout(WAIT).unwrap();
        stop.join().unwrap();
    }
}
