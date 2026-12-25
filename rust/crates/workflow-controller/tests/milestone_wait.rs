//! `WaitingPreflightTest` of the Controller's `test_pull_request_lifecycle.py`, with the same names,
//! for what a real repository does not show: the wait itself, over scripted outcomes and a clock
//! that only its sleeps move. The parity case `c15c-wait` compares whole waiting steps with Python.

use std::cell::{Cell, RefCell};

use workflow_controller::milestone_branch::{
    keyboard_interrupt, poll_waitable, BranchError, Wait, WaitError,
};

type Look = Result<&'static str, BranchError>;

/// What a wait did.
struct Told {
    found: Result<&'static str, WaitError>,
    sleeps: Vec<f64>,
    waits: Vec<(String, String)>,
    /// The looks that were not taken.
    left: usize,
}

/// Waits from `first` on, and looks at `next` one after another. `!` starts an outcome that no
/// waiting changes. The sleep number `stop` ends on Ctrl-C.
fn wait(
    first: &'static str,
    next: Vec<Look>,
    (wait_seconds, poll_seconds): (u64, u64),
    stop: usize,
) -> Told {
    let now = Cell::new(1000.0);
    let sleeps = RefCell::new(Vec::new());
    let waits = RefCell::new(Vec::new());
    let mut next = next.into_iter();
    let seams = Wait {
        wait_seconds,
        poll_seconds,
        clock: &|| "2026-09-25T00:00:00Z".to_owned(),
        on_wait: &|code, deadline| {
            waits
                .borrow_mut()
                .push((code.to_owned(), deadline.to_owned()));
        },
        sleep: &|seconds| {
            sleeps.borrow_mut().push(seconds);
            now.set(now.get() + seconds);
            if sleeps.borrow().len() == stop {
                return Err(keyboard_interrupt());
            }
            Ok(())
        },
        monotonic: &|| now.get(),
    };
    let code = |outcome: &&str| (!outcome.starts_with('!')).then(|| (*outcome).to_owned());
    let found = poll_waitable(
        first,
        || next.next().expect("one look too many"),
        code,
        &seams,
    );
    Told {
        found,
        left: next.len(),
        sleeps: sleeps.into_inner(),
        waits: waits.into_inner(),
    }
}

fn codes(told: &Told) -> Vec<&str> {
    told.waits.iter().map(|(code, _)| code.as_str()).collect()
}

#[test]
fn one_step_waits_from_pending_checks_to_the_release_and_stops() {
    let next = vec![Ok("merge_pending"), Ok("release_pending"), Ok("!closed")];
    let told = wait("checks_pending", next, (3600, 30), 0);
    assert_eq!(told.found.unwrap(), "!closed");
    assert_eq!(told.sleeps, [30.0, 30.0, 30.0]);
    let deadline = "2026-09-25T01:00:00Z";
    let expected = ["checks_pending", "merge_pending", "release_pending"];
    assert_eq!(
        told.waits,
        expected.map(|code| (code.to_owned(), deadline.to_owned()))
    );
}

#[test]
fn the_budget_is_one_per_step_and_returns_the_last_gate() {
    let checks = || Ok("checks_pending");
    let next = vec![checks(), checks(), checks(), Ok("merge_pending"), checks()];
    let told = wait("checks_pending", next, (100, 30), 0);
    // The last gate appeared when the time was up, so it was never waited for.
    assert_eq!(codes(&told), ["checks_pending"]);
    assert_eq!(told.sleeps, [30.0, 30.0, 30.0, 10.0]);
    assert_eq!((told.found.unwrap(), told.left), ("merge_pending", 1));
}

#[test]
fn a_gate_seen_again_is_announced_once() {
    let next = vec![Ok("b"), Ok("a"), Ok("b"), Ok("!")];
    let told = wait("a", next, (3600, 30), 0);
    assert_eq!(codes(&told), ["a", "b"]);
    assert_eq!(told.sleeps.len(), 4);
}

fn interrupted(told: &Told) -> &workflow_controller::milestone_branch::WaitInterrupted {
    match &told.found {
        Err(WaitError::Interrupted(stop)) => stop,
        other => panic!("{other:?}"),
    }
}

#[test]
fn ctrl_c_during_the_sleep_is_a_wait_interrupted() {
    let told = wait("checks_pending", vec![Ok("!")], (3600, 30), 1);
    let stop = interrupted(&told);
    assert_eq!(stop.code, "checks_pending");
    assert_eq!(
        stop.message(),
        "interrupted while waiting at checks_pending (the wait would have ended at \
         2026-09-25T01:00:00Z); the next step continues from the binding's last state"
    );
    assert_eq!((told.left, told.waits.len()), (1, 1));
}

#[test]
fn ctrl_c_during_the_re_read_between_sleeps_is_a_wait_interrupted() {
    let next = vec![Ok("merge_pending"), Err(keyboard_interrupt()), Ok("!")];
    let told = wait("checks_pending", next, (3600, 30), 0);
    // The gate that was waited for last, and the end of the one wait.
    let stop = interrupted(&told);
    assert_eq!(
        (stop.code.as_str(), stop.deadline.as_str()),
        ("merge_pending", "2026-09-25T01:00:00Z")
    );
    assert_eq!((told.sleeps.len(), told.left), (2, 1));
}

#[test]
fn zero_seconds_never_sleeps() {
    let told = wait("checks_pending", vec![Ok("!")], (0, 30), 0);
    assert_eq!(told.found.as_ref().unwrap(), &"checks_pending");
    assert_eq!((told.sleeps.len(), told.waits.len(), told.left), (0, 0, 1));
}

#[test]
fn a_gate_that_is_not_waitable_returns_at_once() {
    let told = wait("!checks_failing", vec![Ok("!")], (3600, 30), 0);
    assert_eq!(told.found.as_ref().unwrap(), &"!checks_failing");
    assert_eq!((told.sleeps.len(), told.waits.len(), told.left), (0, 0, 1));
}
