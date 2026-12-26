use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    time::Duration,
};
use workflow_controller::observe::{FdSink, Tail, PIPE_RESERVE_BYTES};
use workflow_core::sys_access::{pipe, pipe_fill};
use workflow_core::temp::{SystemTempRoot, TempRoot};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(SystemTempRoot.make_dir("observe-").unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_tail_opens_the_file_for_reading() {
    let dir = Scratch::new();
    let path = dir.0.join("log");
    fs::write(&path, "x\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

    assert_eq!(Tail::new(&path).read_lines(), ["x"]);
    assert_eq!(fs::read(&path).unwrap(), b"x\n");
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o444
    );
}

#[test]
fn iteration_drains_a_batch_then_polls_for_new_lines() {
    let dir = Scratch::new();
    let path = dir.0.join("log");
    fs::write(&path, b"one\ntwo\nthr").unwrap();
    let mut tail = Tail::new(&path);
    let mut lines = (&mut tail).into_iter();

    assert_eq!(lines.next().as_deref(), Some("one"));
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(b"ee\nlast")
        .unwrap();
    assert_eq!(lines.next().as_deref(), Some("two"));
    assert_eq!(lines.next().as_deref(), Some("three"));
    assert_eq!(tail.flush(), ["last"]);
}

fn sink() -> (File, File, FdSink) {
    let (read, write) = pipe().unwrap();
    let write = File::from(write);
    let sink = FdSink::with_wait(write.try_clone().unwrap(), Duration::from_millis(50));
    (File::from(read), write, sink)
}

#[test]
fn the_sink_writes_whole_lines() {
    let (mut read, write, mut sink) = sink();
    let long = "x".repeat(4096 * 2 + 5);
    sink.write_line("hello").unwrap();
    sink.write_line(&long).unwrap();
    assert!(!sink.is_disabled());
    drop((write, sink));
    let mut text = String::new();
    read.read_to_string(&mut text).unwrap();
    assert_eq!(text, format!("hello\n{long}\n"));
}

#[test]
fn a_stalled_pipe_disables_the_sink_and_keeps_the_reserve_free() {
    let (mut read, write, mut sink) = sink();
    let line = "y".repeat(1000);
    let written = (0..10_000)
        .take_while(|_| {
            sink.write_line(&line).unwrap();
            !sink.is_disabled()
        })
        .count();
    let (capacity, unread) = pipe_fill(&write).unwrap();
    assert!(sink.is_disabled());
    assert_eq!(unread, written * 1001);
    assert!(capacity - unread >= PIPE_RESERVE_BYTES);
    assert!(capacity - unread < PIPE_RESERVE_BYTES + 1001);

    // It stays disabled, also when the reader goes on, and writes no note.
    let mut data = vec![0; unread];
    read.read_exact(&mut data).unwrap();
    sink.write_line("more").unwrap();
    sink.fail(&"late");
    assert_eq!(pipe_fill(&write).unwrap().1, 0);
}

#[test]
fn a_closed_reader_is_an_error_and_fail_disables_quietly() {
    let (read, _write, mut sink) = sink();
    drop(read);
    let error = sink.write_line("x").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert!(!sink.is_disabled());
    sink.fail(&error);
    assert!(sink.is_disabled());
}

#[test]
fn a_failure_leaves_one_note() {
    let dir = Scratch::new();
    let path = dir.0.join("out");
    let mut sink = FdSink::new(File::create(&path).unwrap());
    sink.write_line("one").unwrap();
    sink.fail(&"no text");
    sink.fail(&"again");
    sink.write_line("two").unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "one\nworkflow-controller: warning: --follow stopped rendering: no text\n"
    );
}
