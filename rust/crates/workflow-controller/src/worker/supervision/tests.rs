//! The two tests of `OwnershipProvenanceTest` and `CmdlineFillTest` of `tests/test_worker.py` that
//! ask what is published: only a change of the signature is. `c13c-supervise-*` compares the
//! published changes of whole supervisions.

use workflow_core::sys_access::{signal_process, Signal};

use super::*;

fn object(fields: Vec<(&str, Value)>) -> Value {
    Value::Dict(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn details(source: &str, cmdline: &str) -> Value {
    let owned = object(vec![
        ("pid", Value::int(4_200_001)),
        ("start_ticks", Value::int(500)),
        ("source", text(source)),
        ("cmdline", text(cmdline)),
    ]);
    object(vec![
        ("owned_processes", Value::List(vec![owned])),
        ("excluded_processes", Value::List(vec![])),
        ("scan", text("verified")),
        ("waiting_on", object(vec![])),
    ])
}

/// Which of these details, given one after the other, have a new signature.
fn changed(sequence: &[Value]) -> Vec<bool> {
    let mut published = None;
    let mut is_new = |details| {
        let signature = Some(signature(DRAINING, details).unwrap());
        std::mem::replace(&mut published, signature.clone()) != signature
    };
    sequence.iter().map(&mut is_new).collect()
}

#[test]
fn test_a_relabel_changes_the_signature_and_is_published() {
    let sequence = ["group", "group", "tag", "tag"].map(|source| details(source, "x"));
    assert_eq!(changed(&sequence), [true, false, true, false]);
}

#[test]
fn test_the_fill_is_published_once_and_nothing_else_is() {
    let sequence = ["", "", "bash -c gated", "bash -c gated"].map(|line| details("group", line));
    assert_eq!(changed(&sequence), [true, false, true, false]);
}

/// The anchor may end between the look and the request.
#[test]
fn a_request_to_a_process_that_is_gone_is_no_error() {
    const NOBODY: i32 = 1 << 30; // Above every process id of Linux.
    let signalled = signal_process(NOBODY, Signal::User1);
    assert_eq!(signalled.as_ref().unwrap_err().raw_os_error(), Some(3));
    assert!(unless_gone(signalled, ()).is_ok());
    let refused = std::io::Error::from_raw_os_error(1);
    assert_eq!(
        unless_gone(Err::<(), _>(refused), ())
            .unwrap_err()
            .class_name(),
        "PermissionError"
    );
}
