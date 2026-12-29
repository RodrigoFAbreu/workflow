//! `OwnershipProvenanceTest` and `CmdlineFillTest` of `tests/test_worker.py`. Their two tests of
//! what is published are in `src/worker/supervision/tests.rs`. The parity cases `c13b-ownership-*`
//! compare longer sequences.

use super::*;
use crate::worker::fake_proc::{FakeProc, Process};
use crate::worker::ProcessContext;

const TAG: &str = "c13b-tag";
const PGID: i32 = 4_200_000;
const ESCAPEE: i32 = PGID + 1;

fn worker() -> WorkerProcess {
    WorkerProcess {
        pid: PGID,
        pgid: Some(PGID),
        start_ticks: Some(PyInt::from_u64(1)),
        context: ProcessContext::default(),
    }
}

fn ownership() -> Ownership {
    Ownership::new(TAG, &worker(), None, BTreeSet::new(), true)
}

/// A process as one scan sees it.
#[derive(Clone, Copy)]
struct Seen {
    pid: i32,
    pgrp: i32,
    tag: bool,
    ppid: i32,
    ticks: i32,
    cmdline: &'static str,
}

const IN_GROUP: Seen = Seen {
    pid: ESCAPEE,
    pgrp: PGID,
    tag: true,
    ppid: 1,
    ticks: 500,
    cmdline: "bash -c gated",
};
const ESCAPED: Seen = Seen {
    pgrp: ESCAPEE,
    tag: false,
    ..IN_GROUP
};

fn show(fake: &FakeProc, seen: Seen) {
    let process = Process {
        state: "S",
        ppid: seen.ppid,
        pgrp: seen.pgrp,
        session: seen.pgrp,
        start_ticks: seen.ticks,
    };
    fake.process(seen.pid, process);
    let tag = format!("{OWNERSHIP_VAR}={TAG}\0");
    let environ = if seen.tag { &tag } else { "PATH=/bin\0" };
    fake.write(&format!("{}/environ", seen.pid), environ);
    let end = if seen.cmdline.is_empty() { "" } else { "\0" };
    let cmdline = seen.cmdline.replace(' ', "\0") + end;
    fake.write(&format!("{}/cmdline", seen.pid), &cmdline);
}

fn entry(source: &str, cmdline: &str) -> OwnedProcess {
    OwnedProcess {
        pid: PyInt::from_i64(ESCAPEE.into()),
        start_ticks: Value::int(500),
        source: text(source),
        cmdline: text(cmdline),
    }
}

fn first_sighting(fake: &FakeProc) -> Ownership {
    let mut ownership = ownership();
    show(fake, IN_GROUP);
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.entries(), [entry("group", "bash -c gated")]);
    ownership
}

// ---- OwnershipProvenanceTest ----

#[test]
fn test_an_escapee_that_left_the_group_with_the_tag_is_relabelled_tag() {
    let fake = FakeProc::new();
    let mut ownership = first_sighting(&fake);
    let escaped = Seen {
        tag: true,
        cmdline: "fake-claude-orphan 2",
        ..ESCAPED
    };
    show(&fake, escaped);
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.entries(), [entry("tag", "bash -c gated")]);
    assert_eq!(ownership.sample(), [entry("group", "bash -c gated")]);
}

#[test]
fn test_without_the_tag_an_adopted_escapee_is_relabelled_adopted() {
    let fake = FakeProc::new();
    let mut ownership = first_sighting(&fake);
    let ppid = own_id();
    show(&fake, Seen { ppid, ..ESCAPED });
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.entries(), [entry("adopted", "bash -c gated")]);
}

#[test]
fn test_a_process_found_only_by_its_record_keeps_its_recorded_source() {
    let fake = FakeProc::new();
    let mut ownership = first_sighting(&fake);
    show(&fake, ESCAPED);
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.entries(), [entry("group", "bash -c gated")]);
}

#[test]
fn test_a_changed_start_ticks_still_drops_the_entry() {
    let fake = FakeProc::new();
    let mut ownership = first_sighting(&fake);
    show(
        &fake,
        Seen {
            ticks: 501,
            ..ESCAPED
        },
    );
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.entries(), []);
}

#[test]
fn test_the_relabel_changes_no_membership() {
    let fake = FakeProc::new();
    let (daemon, stranger) = (ESCAPEE + 1, ESCAPEE + 2);
    show(&fake, IN_GROUP);
    let gpg = Seen {
        pid: daemon,
        cmdline: "gpg-agent --daemon",
        ..IN_GROUP
    };
    show(&fake, gpg);
    let other = Seen {
        pid: stranger,
        pgrp: stranger,
        ..ESCAPED
    };
    show(&fake, other);
    let ppid = own_id();
    let steps = [
        IN_GROUP,
        Seen {
            tag: true,
            ..ESCAPED
        },
        Seen { ppid, ..ESCAPED },
        ESCAPED,
        Seen {
            ticks: 501,
            ..ESCAPED
        },
    ];
    let (mut relabelled, mut first_seen) = (ownership(), ownership());
    let membership = |o: &Ownership| {
        let owned: Vec<PyInt> = o.owned.keys().cloned().collect();
        let excluded = o.excluded_entries();
        (
            owned,
            o.outside_group.clone(),
            excluded,
            o.seen_count(),
            o.verifiable,
        )
    };
    for step in steps {
        show(&fake, step);
        relabelled.scan(&fake.reaper);
        first_seen.scan(&fake.reaper);
        for entry in first_seen.owned.values_mut() {
            entry.source = text("group");
        }
        assert_eq!(membership(&relabelled), membership(&first_seen));
    }
    assert_eq!(relabelled.seen_count(), Value::int(1));
    let excluded = relabelled.excluded_entries();
    assert_eq!(excluded.len(), 1);
    assert_eq!(
        (excluded[0].pid, excluded[0].pattern),
        (daemon, "gpg-agent")
    );
}

// ---- CmdlineFillTest ----

fn scan(fake: &FakeProc, ownership: &mut Ownership, seen: Seen, cmdline: &'static str) -> String {
    show(fake, Seen { cmdline, ..seen });
    ownership.scan(&fake.reaper);
    let [entry] = &ownership.entries()[..] else {
        panic!("not one process is owned");
    };
    let Value::Str(cmdline) = &entry.cmdline else {
        panic!("not a text");
    };
    cmdline.clone()
}

#[test]
fn test_an_entry_first_read_empty_takes_the_next_non_empty_read_once() {
    let (fake, mut ownership) = (FakeProc::new(), ownership());
    for (read, kept) in [
        ("", ""),
        ("", ""),
        ("bash -c gated", "bash -c gated"),
        ("", "bash -c gated"),
        ("sleep 3", "bash -c gated"),
    ] {
        assert_eq!(scan(&fake, &mut ownership, IN_GROUP, read), kept);
        assert_eq!(ownership.entries(), [entry("group", kept)]);
        assert_eq!(ownership.sample(), [entry("group", kept)]);
    }
    assert_eq!(ownership.seen_count(), Value::int(1));
}

#[test]
fn test_a_non_empty_entry_keeps_its_text_through_an_empty_and_a_different_read() {
    let (fake, mut ownership) = (FakeProc::new(), ownership());
    for read in ["bash -c gated", "", "fake-claude-orphan 2"] {
        assert_eq!(scan(&fake, &mut ownership, IN_GROUP, read), "bash -c gated");
    }
    assert_eq!(ownership.sample(), [entry("group", "bash -c gated")]);
}

#[test]
fn test_an_empty_recorded_entry_fills_after_a_reattach() {
    let fake = FakeProc::new();
    let recorded = [entry("tag", "")];
    let mut ownership = Ownership::recorded(TAG, &worker(), None, recorded, None).unwrap();
    assert_eq!(ownership.seen_count(), Value::int(1));
    let read = scan(&fake, &mut ownership, ESCAPED, "fake-claude-orphan 2");
    assert_eq!(read, "fake-claude-orphan 2");
    assert_eq!(ownership.entries(), [entry("tag", "fake-claude-orphan 2")]);
}

// ---- the kill ----

#[test]
fn only_the_recorded_process_outside_the_group_is_killed() {
    let fake = FakeProc::new();
    let mut ownership = ownership();
    let tagged = |pid| Seen {
        pid,
        pgrp: pid,
        tag: true,
        ..IN_GROUP
    };
    let [same, reused, gone] = [2, 3, 4].map(|n| PGID + n);
    show(&fake, IN_GROUP);
    for pid in [same, reused, gone] {
        show(&fake, tagged(pid));
    }
    ownership.scan(&fake.reaper);
    assert_eq!(ownership.outside_group(), [same, reused, gone]);
    let other = Seen {
        ticks: 501,
        ..tagged(reused)
    };
    show(&fake, other);
    std::fs::remove_dir_all(fake.root.join(gone.to_string())).unwrap();
    for (errno, escapes) in [
        (None, false),
        (Some(3), false),
        (Some(1), false),
        (Some(22), true),
    ] {
        let mut killed = Vec::new();
        let done = ownership.end_outside_with(&fake.root, |pid| {
            killed.push(pid);
            errno.map_or(Ok(true), |n| Err(io::Error::from_raw_os_error(n)))
        });
        assert_eq!(killed, [same]);
        assert_eq!(done.is_err(), escapes);
    }
}

#[test]
fn no_process_carries_an_empty_tag() {
    let root = workflow_core::temp::make_dir_in(Path::new("/tmp"), "wct-").unwrap();
    std::fs::create_dir(root.join("7")).unwrap();
    let carries = |tags: &str, tag: &str| {
        let environ = format!("A=b\0{OWNERSHIP_VAR}={tags}\0");
        std::fs::write(root.join("7/environ"), environ).unwrap();
        carries_tag(&root, 7, tag)
    };
    let found = [
        carries("one:two", "two"),
        carries("", ""),
        carries("one::two", ""),
    ];
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(found, [true, false, false]);
}
