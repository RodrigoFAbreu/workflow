//! Mirrors `tests/test_notify.py` class by class, and has what a parity case cannot show about the
//! notifications: a panic in the sender, and a key that is in no file and no `Debug` text. The
//! `c11-` parity cases have the exact texts, waits and requests.

mod notify_hub;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify_hub::{Hub, Step};
use workflow_controller::notify::{self, *};
use workflow_controller::value::{loads, Value};
use workflow_platform::process::Interrupts;

const KEY: &str = "made-up-key-of-the-tests";

/// A new directory, removed at the end, a failed assertion included.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c11-notify-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }

    fn write(&self, name: &str, text: &str, mode: u32) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn json(text: &str) -> Value {
    loads(text).unwrap()
}

fn text(value: &str) -> Value {
    Value::Str(value.to_owned())
}

fn validated(mapping: &str) -> (Value, Vec<String>) {
    validate_events_mapping(&json(mapping)).unwrap()
}

/// An event of the repository `repo` with a title of its own.
fn event_of(event_type: &str, ident: &str, title: &str) -> Event {
    let what = Occurrence {
        repository: "repo",
        ident,
        title,
        ..Occurrence::default()
    };
    build_event(event_type, &what, None).unwrap()
}

fn event(ident: &str) -> Event {
    event_of("step_done", ident, &format!("title {ident}"))
}

/// A server, a runtime root and the waits of the notifiers.
struct World {
    hub: Hub,
    root: Scratch,
    sleeps: Arc<Mutex<Vec<u64>>>,
}

impl World {
    fn new() -> World {
        World {
            hub: Hub::new(),
            root: Scratch::new(),
            sleeps: Arc::default(),
        }
    }

    fn credentials(&self) -> Credentials {
        Credentials {
            url: Some(self.hub.url.clone()),
            url_source: Some("test".to_owned()),
            key: Some(KEY.to_owned()),
            key_source: Some("test".to_owned()),
            ..Credentials::default()
        }
    }

    fn seams(&self) -> Seams {
        let sleeps = Arc::clone(&self.sleeps);
        Seams {
            sleep: Box::new(move |seconds| sleeps.lock().unwrap().push(seconds)),
            clock: Box::new(|| "2026-10-12T00:00:00Z".to_owned()),
            ..Seams::default()
        }
    }

    fn with(&self, config: NotifierConfig, credentials: Credentials) -> Notifier {
        Notifier::new(config, &self.root.0, credentials, self.seams())
    }

    fn notifier(&self, attempts: u64) -> Notifier {
        self.with(config(attempts), self.credentials())
    }

    /// A notifier with this transport in place of the real one.
    fn scripted(
        &self,
        transport: impl Fn(&Outgoing) -> Attempt + Send + Sync + 'static,
    ) -> Notifier {
        let seams = Seams {
            transport: Box::new(transport),
            ..self.seams()
        };
        Notifier::new(config(1), &self.root.0, self.credentials(), seams)
    }

    /// A notifier with this clock and `timeout_seconds` 30, whose requests wait until the other end
    /// is dropped.
    fn hung(&self, clock: impl Fn() -> f64 + Send + Sync + 'static) -> (Notifier, Sender<()>) {
        let (release, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let seams = Seams {
            transport: Box::new(move |_| {
                let _ = wait.lock().unwrap().recv();
                Attempt::Answered(200)
            }),
            monotonic: Box::new(clock),
            ..self.seams()
        };
        let patient = NotifierConfig {
            timeout_seconds: 30,
            ..config(1)
        };
        (
            Notifier::new(patient, &self.root.0, self.credentials(), seams),
            release,
        )
    }

    /// Lets the request of [`World::hung`] end and waits for its line. The sender writes that after the
    /// answer, and would make the folder anew when it is removed before.
    fn let_go(&self, release: Sender<()>) {
        drop(release);
        let started = Instant::now();
        while self.lines(None).is_empty() {
            assert!(started.elapsed() < Duration::from_secs(20), "no line");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn lines(&self, run_id: Option<&str>) -> Vec<Value> {
        let folder = run_id.map_or(self.root.0.clone(), |id| self.root.0.join("runs").join(id));
        let text = std::fs::read_to_string(folder.join(NOTIFICATIONS_LOG)).unwrap_or_default();
        text.lines().map(json).collect()
    }

    fn all(&self, field: &str) -> Vec<Value> {
        let lines = self.lines(None).into_iter();
        lines
            .map(|line| line.get(field).cloned().unwrap())
            .collect()
    }

    fn statuses(&self) -> Vec<Value> {
        self.all("status")
    }

    fn last(&self, field: &str) -> Value {
        let lines = self.lines(None);
        lines.last().unwrap().get(field).cloned().unwrap()
    }
}

fn config(attempts: u64) -> NotifierConfig {
    NotifierConfig {
        attempts,
        ..NotifierConfig::default()
    }
}

fn flushed(notifier: &Notifier) -> bool {
    notifier.flush(Some(30.0), false, &Interrupts::never())
}

fn send_all(notifier: &Notifier, events: impl IntoIterator<Item = Event>) {
    for event in events {
        notifier.emit(event, None, false);
    }
    assert!(flushed(notifier));
}

fn texts(names: &[&str]) -> Vec<Value> {
    names.iter().map(|name| text(name)).collect()
}

// ---------------------------------------------------------------------------
// ResolutionTest
// ---------------------------------------------------------------------------

#[test]
fn every_event_has_a_kind_default() {
    for (name, kind) in EVENT_TABLE {
        let expected = match kind {
            "state" => ("INFO", "LOW"),
            "info" => ("INFO", "NORMAL"),
            "gate" => ("ACTION_REQUIRED", "HIGH"),
            "blocker" => ("BLOCKED", "CRITICAL"),
            other => panic!("{other}"),
        };
        let row = resolve(name, None).unwrap();
        assert_eq!((&*row.category, &*row.severity), expected, "{name}");
        let off = ["usage_released", "usage_reservation_expired"].contains(&name);
        assert_eq!(row.enabled, !off, "{name}");
    }
}

#[test]
fn the_waits_are_low_state_events_that_the_operator_can_switch_off() {
    for name in ["checks_wait", "orchestrator_wait"] {
        assert_eq!(kind_of(name).unwrap(), "state");
        let row = resolve(name, None).unwrap();
        assert_eq!(
            (row.enabled, &*row.category, &*row.severity),
            (true, "INFO", "LOW")
        );
        let (clean, ignored) = validated(&format!(
            r#"{{"events": {{"{name}": {{"enabled": false}}}}}}"#
        ));
        assert!(ignored.is_empty());
        assert!(!resolve(name, Some(&clean)).unwrap().enabled);
    }
}

#[test]
fn an_event_entry_wins_over_a_kind_entry_field_by_field() {
    let (clean, ignored) = validated(
        r#"{"kinds": {"state": {"severity": "high"}, "info": {"enabled": false}},
            "events": {"step_done": {"category": "COMPLETED"},
                       "milestone_accepted": {"enabled": true, "severity": "CRITICAL"}}}"#,
    );
    assert!(ignored.is_empty());
    let row = resolve("step_done", Some(&clean)).unwrap();
    assert_eq!(
        (row.enabled, &*row.category, &*row.severity),
        (true, "COMPLETED", "HIGH")
    );
    let sources = (
        row.sources.enabled,
        row.sources.category,
        row.sources.severity,
    );
    assert_eq!(sources, ("default", "event", "kind"));
    let row = resolve("milestone_accepted", Some(&clean)).unwrap();
    assert_eq!(
        (row.enabled, &*row.category, &*row.severity),
        (true, "INFO", "CRITICAL")
    );
    assert!(!resolve("pr_merged", Some(&clean)).unwrap().enabled);
}

#[test]
fn a_bad_value_is_an_error_and_unknown_names_are_ignored() {
    for bad in [
        r#"{"kinds": {"state": {"severity": "LOUD"}}}"#,
        r#"{"events": {"step_done": {"enabled": "yes"}}}"#,
        r#"{"events": {"step_done": {"category": 3}}}"#,
        r#"{"events": []}"#,
        r#""x""#,
    ] {
        assert!(validate_events_mapping(&json(bad)).is_err(), "{bad}");
    }
    let (clean, ignored) = validated(
        r#"{"events": {"no_such_event": {"enabled": false}, "step_done": {"colour": "red"}},
            "kinds": {"weird": {}}, "extra": 1}"#,
    );
    let ignored: BTreeSet<&str> = ignored.iter().map(String::as_str).collect();
    let expected = [
        "events.no_such_event",
        "events.step_done.colour",
        "extra",
        "kinds.weird",
    ];
    assert_eq!(ignored, BTreeSet::from(expected));
    assert_eq!(clean, json(r#"{"kinds": {}, "events": {"step_done": {}}}"#));
}

#[test]
fn underscore_fields_are_ignored_silently() {
    let (clean, ignored) = validated(
        r#"{"_help": "x", "kinds": {"state": {"enabled": true, "_what": "y"}},
            "events": {"_note": 1, "step_done": {"_kind": "state", "severity": "NORMAL"}}}"#,
    );
    assert!(ignored.is_empty());
    let events = clean.get("events").unwrap();
    assert_eq!(*events, json(r#"{"step_done": {"severity": "NORMAL"}}"#));
}

// ---------------------------------------------------------------------------
// BodyTest
// ---------------------------------------------------------------------------

#[test]
fn the_body_has_every_field_in_its_shape() {
    let what = Occurrence {
        repository: "repo",
        ident: "x",
        title: "Approve the plan",
        work_item: Some("wi-1"),
        message: Some("Run /satisfy-gate"),
        link: Some("https://example.test/pr/1"),
        occurred_at: Some("2026-10-12T00:00:00Z"),
        metadata: &[("gate".to_owned(), text("plan"))],
    };
    let body = build_event("user_gate", &what, None).unwrap().body;
    let expected = json(
        r#"{"category": "ACTION_REQUIRED", "severity": "HIGH", "title": "Approve the plan",
            "context": "repo/wi-1",
            "metadata": {"lane": "workflow-controller", "repository": "repo", "kind": "gate",
                         "event_type": "user_gate", "work_item": "wi-1", "gate": "plan"},
            "message": "Run /satisfy-gate", "link": "https://example.test/pr/1",
            "occurredAt": "2026-10-12T00:00:00Z"}"#,
    );
    assert_eq!(body, expected);
}

#[test]
fn the_limits_and_the_rule_of_the_context() {
    let (title, message) = ("t".repeat(500), "m".repeat(9000));
    let what = Occurrence {
        repository: "repo",
        ident: "x",
        title: &title,
        message: Some(&message),
        ..Occurrence::default()
    };
    let body = build_event("step_done", &what, None).unwrap().body;
    assert_eq!(body.get("title"), Some(&text(&title[..200])));
    assert_eq!(body.get("message"), Some(&text(&message[..4000])));
    assert_eq!(sanitize_context(".worktree"), "worktree");
    assert_eq!(sanitize_context("..."), "workflow-controller");
    assert_eq!(sanitize_context("my repo"), "my-repo");
    assert_eq!(sanitize_context(&"a".repeat(500)).len(), 200);
    assert_eq!(repository_name(Path::new("/tmp/.hidden")), "hidden");
    assert_eq!(context_for("repo", Some("wi")), "repo/wi");
}

#[test]
fn a_key_is_safe_short_and_of_one_repository() {
    assert_eq!(event("same"), event("same"));
    assert_eq!(
        idempotency_key("step_done", "repo", "job-1"),
        "wc-step_done-repo-job-1"
    );
    let safe = |c: char| c.is_ascii_alphanumeric() || "._:-".contains(c);
    assert!(idempotency_key("step_done", "repo", "a b/c")
        .chars()
        .all(safe));
    let long = idempotency_key("step_done", "repo", &"x".repeat(400));
    assert!(long.len() <= KEY_LIMIT);
    assert_eq!(long, idempotency_key("step_done", "repo", &"x".repeat(400)));
    assert_ne!(
        idempotency_key("release_published", "a", "v1.9.0"),
        idempotency_key("release_published", "b", "v1.9.0")
    );
}

/// All of `identities` differ from each other.
fn distinct(identities: Vec<String>) {
    let set: BTreeSet<&String> = identities.iter().collect();
    assert_eq!(set.len(), identities.len(), "{identities:?}");
}

#[test]
fn an_identity_changes_with_each_part_that_counts() {
    let n = Value::int;
    let lifecycle = |item, state, revision, gate| {
        lifecycle_gate_identity(item, state, &n(revision), gate).unwrap()
    };
    distinct(vec![
        lifecycle("wi", "AWAITING", 7, "gate_x"),
        lifecycle("wi", "OTHER", 7, "gate_x"),
        lifecycle("wi", "AWAITING", 8, "gate_x"),
        lifecycle("other", "AWAITING", 7, "gate_x"),
        lifecycle("wi", "AWAITING", 7, "gate_y"),
    ]);
    let branch = |item, generation, gate, episode: &str| {
        branch_gate_identity(item, &n(generation), gate, &json(episode)).unwrap()
    };
    distinct(vec![
        branch("wi", 1, "checks_failing", r#"["head", "at", 1]"#),
        branch("wi2", 1, "checks_failing", r#"["head", "at", 1]"#),
        branch("wi", 2, "checks_failing", r#"["head", "at", 1]"#),
        branch("wi", 1, "merge_held", r#"["head", "at", 1]"#),
        branch("wi", 1, "checks_failing", r#"["head2", "at", 1]"#),
        branch("wi", 1, "checks_failing", r#"["head", "at2", 1]"#),
        branch("wi", 1, "checks_failing", r#"["head", "at", 2]"#),
    ]);
    let paused = |provider, window, repository, until: Option<&str>, run| {
        let until = until.map_or(Value::None, text);
        usage_paused_identity(
            &text(provider),
            &text(window),
            repository,
            &until,
            &text(run),
        )
        .unwrap()
    };
    distinct(vec![
        paused("claude", "five_hour", "repo", Some("T0"), "run-1"),
        paused("codex", "five_hour", "repo", Some("T0"), "run-1"),
        paused("claude", "weekly", "repo", Some("T0"), "run-1"),
        paused("claude", "five_hour", "other", Some("T0"), "run-1"),
        paused("claude", "five_hour", "repo", Some("T1"), "run-1"),
        paused("claude", "run_cap", "repo", None, "run-1"),
        paused("claude", "run_cap", "repo", None, "run-2"),
    ]);
    assert_eq!(
        paused("claude", "weekly", "repo", Some("T0"), "run-1"),
        paused("claude", "weekly", "repo", Some("T0"), "run-2")
    );
}

// ---------------------------------------------------------------------------
// SenderTest
// ---------------------------------------------------------------------------

#[test]
fn a_request_has_the_key_the_type_and_the_path() {
    let world = World::new();
    send_all(&world.notifier(3), [event("a")]);
    let [request] = &world.hub.take()[..] else {
        panic!("one request");
    };
    assert_eq!(request.first, "POST /api/v1/events HTTP/1.1");
    assert_eq!(request.headers["authorization"], format!("Bearer {KEY}"));
    assert_eq!(request.headers["idempotency-key"], "wc-step_done-repo-a");
    assert_eq!(request.headers["content-type"], "application/json");
    assert_eq!(json(&request.body), event("a").body);
    assert_eq!(world.statuses(), texts(&[SENT]));
    assert_eq!(world.last("idempotency_key"), text("wc-step_done-repo-a"));
}

#[test]
fn a_busy_server_is_tried_again_after_doubling_waits() {
    let world = World::new();
    for status in [429, 500, 502, 503] {
        world.sleeps.lock().unwrap().clear();
        world
            .hub
            .queue([Step::Status(status), Step::Status(status)]);
        send_all(&world.notifier(3), [event(&format!("r{status}"))]);
        assert_eq!(world.hub.take().len(), 3, "{status}");
        assert_eq!(*world.sleeps.lock().unwrap(), [2, 4], "{status}");
        assert_eq!(world.last("status"), text(SENT), "{status}");
    }
    world.hub.queue([500, 500, 500].map(Step::Status));
    send_all(&world.notifier(3), [event("exhausted")]);
    assert_eq!(world.last("status"), text(FAILED));
    assert_eq!(world.hub.take().len(), 3);
}

#[test]
fn another_4xx_is_a_rejection_after_one_request() {
    let world = World::new();
    for status in [400, 401, 403] {
        world.hub.queue([Step::Status(status)]);
        send_all(&world.notifier(3), [event(&format!("x{status}"))]);
        assert_eq!(world.hub.take().len(), 1, "{status}");
        assert_eq!(world.last("status"), text(REJECTED), "{status}");
    }
}

#[test]
fn a_redirect_is_a_rejection_and_nothing_goes_to_its_target() {
    let (world, other) = (World::new(), Hub::new());
    for status in [300, 301, 302, 303, 304, 307, 308] {
        let targets = [
            format!("{}/api/v1/events", other.url),
            "/elsewhere".into(),
            "http://[bad".into(),
        ];
        for (n, target) in targets.into_iter().enumerate() {
            world.hub.queue([Step::Redirect(status, target)]);
            send_all(&world.notifier(3), [event(&format!("m{status}-{n}"))]);
            assert_eq!(world.hub.take().len(), 1, "{status} {n}");
            assert_eq!(world.last("status"), text(REJECTED));
            assert_eq!(world.last("http_status"), Value::int(status.into()));
            assert_eq!(world.last("attempts"), Value::int(1));
        }
    }
    assert!(other.take().is_empty());
}

#[test]
fn what_the_server_says_about_a_repeated_key() {
    let world = World::new();
    send_all(&world.notifier(3), [event("c")]);
    send_all(&world.notifier(3), [event("c")]);
    assert_eq!(world.last("http_status"), Value::int(200));
    let changed = || event_of("step_done", "c", "another title");
    send_all(&world.notifier(3), [changed()]);
    assert_eq!(world.statuses(), texts(&[SENT, SENT, CONFLICT]));
    assert_eq!(world.hub.take().len(), 3);
    let notifier = world.notifier(3);
    notifier.emit(changed(), None, true);
    assert!(flushed(&notifier));
    assert_eq!(world.last("status"), text(DUPLICATE));
    assert_eq!(world.last("source"), text("server"));
}

#[test]
fn a_lost_connection_is_tried_again_and_a_missing_server_is_a_failure() {
    let world = World::new();
    world.hub.queue([Step::Close]);
    send_all(&world.notifier(2), [event("lost")]);
    assert_eq!(world.statuses(), texts(&[SENT]));
    let credentials = Credentials {
        url: Some("http://127.0.0.1:1".to_owned()),
        ..world.credentials()
    };
    send_all(&world.with(config(2), credentials), [event("dead")]);
    assert_eq!(world.last("status"), text(FAILED));
    assert_eq!(
        world.last("detail"),
        text("unreachable: ConnectionRefusedError")
    );
}

#[test]
fn a_key_is_sent_once_per_process() {
    let world = World::new();
    send_all(&world.notifier(3), [event("k"), event("k")]);
    assert_eq!(world.hub.take().len(), 1);
    let mut lines = world.lines(None);
    lines.retain(|line| line.get("status") == Some(&text(DUPLICATE)));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].get("source"), Some(&text("process")));
}

#[test]
fn three_failed_events_stop_the_sender_for_300_seconds() {
    let world = World::new();
    let clock = Arc::new(Mutex::new(1000.0));
    let now = Arc::clone(&clock);
    let seams = Seams {
        monotonic: Box::new(move || *now.lock().unwrap()),
        ..world.seams()
    };
    let notifier = Notifier::new(config(1), &world.root.0, world.credentials(), seams);
    world.hub.queue([500, 500, 500].map(Step::Status));
    for n in 0..5 {
        notifier.emit(event(&format!("b{n}")), None, false);
    }
    // One deadline for the whole test, so it must lie behind the 300 seconds.
    assert!(notifier.flush(Some(1000.0), false, &Interrupts::never()));
    assert_eq!(
        world.statuses(),
        texts(&[FAILED, FAILED, FAILED, SKIPPED, SKIPPED])
    );
    assert_eq!(world.hub.take().len(), 3);
    *clock.lock().unwrap() += BREAKER_SECONDS;
    send_all(&notifier, [event("b5")]);
    assert_eq!(world.last("status"), text(SENT));
}

#[test]
fn a_full_queue_drops_the_new_event_with_one_line() {
    let world = World::new();
    let (started, first) = channel();
    let (release, wait) = channel::<()>();
    let wait = Mutex::new((started, wait));
    let notifier = world.scripted(move |_| {
        let seam = wait.lock().unwrap();
        let _ = seam.0.send(());
        let _ = seam.1.recv();
        Attempt::Answered(200)
    });
    notifier.emit(event("first"), None, false);
    first.recv().unwrap();
    for n in 0..QUEUE_LIMIT {
        notifier.emit(event(&format!("q{n}")), None, false);
    }
    assert!(world.lines(None).is_empty());
    notifier.emit(event("overflow"), None, false);
    assert_eq!(world.statuses(), texts(&[DROPPED]));
    assert_eq!(
        world.last("idempotency_key"),
        text("wc-step_done-repo-overflow")
    );
    drop(release);
    assert!(flushed(&notifier));
}

#[test]
fn a_flush_ends_at_its_deadline_and_writes_no_line() {
    let world = World::new();
    let started = Instant::now();
    let (notifier, release) = world.hung(move || started.elapsed().as_secs_f64());
    notifier.emit(event("hung"), None, false);
    assert!(!notifier.flush(Some(0.1), false, &Interrupts::never()));
    assert!(started.elapsed() >= Duration::from_millis(100));
    // The deadline is that of the first flush, so there is nothing left to wait for.
    assert!(!notifier.flush(Some(3600.0), false, &Interrupts::never()));
    assert!(world.lines(None).is_empty());
    assert_eq!(notifier.counts(), [("pending", 1)]);
    world.let_go(release);
}

#[test]
fn an_interrupt_in_one_flush_bounds_the_later_ones() {
    let world = World::new();
    let looks = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&looks);
    // Each look at the clock is half a second later.
    let clock = move || f64::from(counted.fetch_add(1, Ordering::Relaxed)) * 0.5;
    let (notifier, release) = world.hung(clock);
    notifier.emit(event("hung"), None, false);
    assert!(!notifier.flush(None, false, &Interrupts::at_checks(&[2])));
    let before = looks.load(Ordering::Relaxed);
    assert!(!notifier.flush(None, false, &Interrupts::never()));
    // Two seconds of looks, not the 30 that are left.
    assert_eq!(looks.load(Ordering::Relaxed) - before, 5);
    world.let_go(release);
}

#[test]
fn a_panic_costs_one_event_and_never_the_sender_or_the_caller() {
    let world = World::new();
    let notifier = world.scripted(|request| {
        if request.idempotency_key.ends_with("boom") {
            panic!("made up");
        }
        Attempt::Answered(200)
    });
    send_all(&notifier, [event("boom"), event("after")]);
    assert_eq!(world.statuses(), texts(&[FAILED, SENT]));
    assert_eq!(
        world.lines(None)[0].get("detail"),
        Some(&text("internal error: panic"))
    );

    let seams = Seams {
        clock: Box::new(|| panic!("made up")),
        ..world.seams()
    };
    let off = NotifierConfig {
        enabled: false,
        ..config(1)
    };
    let notifier = Notifier::new(off, &world.root.0, world.credentials(), seams);
    notifier.emit(event("a"), None, false);
    notifier.emit(event("b"), None, false);
    assert!(flushed(&notifier));
}

#[test]
fn an_exception_of_the_transport_is_recorded_under_its_name() {
    let world = World::new();
    let notifier = world.scripted(|_| Attempt::Raised("RuntimeError"));
    send_all(&notifier, [event("boom"), event("after")]);
    assert_eq!(world.statuses(), texts(&[FAILED, FAILED]));
    assert_eq!(world.last("detail"), text("internal error: RuntimeError"));
}

fn files(folder: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn the_key_is_in_no_file_and_no_debug_text() {
    let world = World::new();
    world.hub.queue([500, 400, 301].map(Step::Status));
    let notifier = world.notifier(2);
    send_all(&notifier, ["k1", "k2", "k3", "k3"].map(event));
    assert!(notifier.note_run_opened("run-1"));
    // A key that the client refuses.
    let credentials = Credentials {
        key: Some(format!("{KEY}\u{7}")),
        ..world.credentials()
    };
    let refused = world.with(config(1), credentials);
    send_all(&refused, [event("refused")]);
    assert_eq!(world.last("detail"), text("internal error: ValueError"));

    let files = files(&world.root.0);
    assert_eq!(files.len(), 2);
    for path in files {
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains(KEY), "{}", path.display());
        assert!(!written.contains("Authorization"), "{}", path.display());
    }
    let outgoing = Outgoing {
        url: world.hub.url.clone(),
        key: KEY.to_owned(),
        idempotency_key: "k".to_owned(),
        body: Vec::new(),
        timeout: Duration::ZERO,
    };
    let shown = format!(
        "{outgoing:?} {notifier:?} {refused:?} {:#?}",
        world.credentials()
    );
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn a_disabled_event_type_is_recorded_and_not_sent() {
    let world = World::new();
    let events = validated(r#"{"events": {"step_done": {"enabled": false}}}"#).0;
    let config = NotifierConfig {
        events: Some(events),
        ..config(1)
    };
    let notifier = world.with(config, world.credentials());
    let others = ["usage_released", "user_gate"].map(|name| event_of(name, "x", "t"));
    send_all(&notifier, [event("off")].into_iter().chain(others));
    assert_eq!(world.statuses(), texts(&[DISABLED, DISABLED, SENT]));
    let requests = world.hub.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(json(&requests[0].body).get("severity"), Some(&text("HIGH")));
}

// ---------------------------------------------------------------------------
// InertAndRunLogTest
// ---------------------------------------------------------------------------

#[test]
fn a_notifier_without_a_key_writes_one_line_that_names_what_it_tried() {
    let world = World::new();
    let credentials = Credentials {
        key: None,
        tried: vec!["a".to_owned(), "b".to_owned()],
        ..world.credentials()
    };
    let notifier = world.with(config(1), credentials);
    assert_eq!(notifier.inert_reason(), Some(NOT_CONFIGURED));
    send_all(&notifier, [event("a"), event("b")]);
    assert_eq!(world.statuses(), texts(&[NOT_CONFIGURED]));
    assert_eq!(
        world.last("detail"),
        text("no SignalHub URL or API key; looked in: a, b")
    );
    assert!(world.hub.take().is_empty());
    assert!(!notifier.note_run_opened("run-1"));
    assert!(world.lines(Some("run-1")).is_empty());
}

#[test]
fn a_notifier_that_is_switched_off_writes_one_line() {
    let world = World::new();
    let off = NotifierConfig {
        enabled: false,
        ..config(1)
    };
    let notifier = world.with(off, world.credentials());
    send_all(&notifier, [event("a"), event("b")]);
    assert_eq!(world.statuses(), texts(&[DISABLED]));
    assert!(!notifier.note_run_opened("run-1"));
    assert!(world.hub.take().is_empty());
}

#[test]
fn the_lines_of_a_run_go_to_its_own_log() {
    let world = World::new();
    let notifier = world.notifier(1);
    assert!(notifier.note_run_opened("run-1"));
    assert!(notifier.note_run_opened("run-2"));
    notifier.emit(event("x"), Some("run-1"), false);
    assert!(flushed(&notifier));
    let statuses = |run_id| -> Vec<Value> {
        let lines = world.lines(Some(run_id)).into_iter();
        lines
            .map(|line| line.get("status").cloned().unwrap())
            .collect()
    };
    assert_eq!(statuses("run-1"), texts(&["notifier_active", SENT]));
    assert_eq!(statuses("run-2"), texts(&["notifier_active"]));
    assert!(world.lines(None).is_empty());
}

// ---------------------------------------------------------------------------
// CredentialsTest
// ---------------------------------------------------------------------------

fn found(
    folder: &Scratch,
    more: &[(&str, &str)],
    url: Option<&str>,
    file: Option<&str>,
) -> Credentials {
    let mut env: Environment = more.iter().map(|(k, v)| (k.into(), v.into())).collect();
    env.insert("SIGNALHUB_CONFIG_DIR".into(), folder.0.clone().into());
    find_credentials(Some(&env), url, file, None).unwrap()
}

#[test]
fn the_places_of_the_url_in_their_order() {
    let folder = Scratch::new();
    let file = folder.write("url", "http://from-file\nsecond line\n", 0o644);
    let first = found(&folder, &[], None, None);
    assert_eq!(first.url.as_deref(), Some("http://from-file"));
    assert_eq!(first.url_source, Some(file));
    let setting = Some("http://setting");
    assert_eq!(found(&folder, &[], setting, None).url.as_deref(), setting);
    let env = [("SIGNALHUB_URL", "http://env")];
    assert_eq!(
        found(&folder, &env, setting, None).url.as_deref(),
        Some("http://env")
    );
}

#[test]
fn the_places_of_the_key_in_their_order() {
    let folder = Scratch::new();
    folder.write("api-key", "fallback-key\n", 0o600);
    let setting = folder.write("setting.key", "setting-key\n", 0o600);
    let file = folder.write("env.key", "envfile-key\n", 0o600);
    let key = |env: &[(&str, &str)], setting| found(&folder, env, None, setting).key.unwrap();
    assert_eq!(key(&[], None), "fallback-key");
    assert_eq!(key(&[], Some(&setting)), "setting-key");
    let file = ("SIGNALHUB_API_KEY_FILE", &*file);
    assert_eq!(key(&[file], Some(&setting)), "envfile-key");
    assert_eq!(
        key(&[file, ("SIGNALHUB_API_KEY", "direct")], Some(&setting)),
        "direct"
    );
}

#[test]
fn a_missing_key_file_falls_through_and_every_place_is_named() {
    let folder = Scratch::new();
    let missing = folder.0.join("missing.key");
    let env = [("SIGNALHUB_API_KEY_FILE", missing.to_str().unwrap())];
    let result = found(&folder, &env, None, Some("also-missing.key"));
    assert!(!result.configured());
    let tried = result.tried.join("\n");
    for place in [
        "$SIGNALHUB_URL",
        "$SIGNALHUB_API_KEY",
        "/missing.key",
        "also-missing.key",
        "/api-key",
        "/url",
    ] {
        assert!(tried.contains(place), "{place}");
    }
}

#[test]
fn the_kill_switch_and_the_warning_about_an_open_key_file() {
    let folder = Scratch::new();
    assert!(!found(&folder, &[], None, None).disabled);
    let switch = folder.write("disabled", "", 0o644);
    let result = found(&folder, &[], None, None);
    assert!(result.disabled);
    assert_eq!(result.disabled_path, Some(switch));

    let loose = folder.write("loose.key", KEY, 0o640);
    let result = found(&folder, &[], None, Some(&loose));
    assert_eq!(result.key.as_deref(), Some(KEY));
    assert_eq!(result.warnings.len(), 1);
    assert!(!result.warnings[0].contains(KEY));
    assert!(!format!("{result:?}").contains(KEY));
    let tight = folder.write("tight.key", KEY, 0o600);
    assert!(found(&folder, &[], None, Some(&tight)).warnings.is_empty());

    assert_eq!(redact_url("https://user:pw@host/x"), "https://host/x");
    assert_eq!(redact_url("http://host:80/x"), "http://host:80/x");
    for (url, shown) in [
        ("HTTPS://user:pw@host/x", "HTTPS://host/x"),
        ("https://user:p@w@host/x", "https://host/x"),
        ("https://user:pw@host", "https://host"),
        ("https://user:pw@host?a=1", "https://host?a=1"),
        ("https://é/x", "https://é/x"),
    ] {
        assert_eq!(redact_url(url), shown);
    }
    let not_shown = "(not shown: it has an @ outside the user part)";
    for url in [
        "https://user:p/w@host/x",
        "https://user:p?w@host/x",
        "https://user:p#w@host/x",
        "ftp://user:pw@host/x",
        "user:pw@host/x",
        "https://host/x@y",
    ] {
        assert_eq!(redact_url(url), not_shown, "{url}");
    }
}

// ---------------------------------------------------------------------------
// InstalledNotifierTest. The only test that uses the notifier of the process.
// ---------------------------------------------------------------------------

#[test]
fn without_an_installed_notifier_nothing_happens_and_with_one_events_go_to_it() {
    let forever = Interrupts::never();
    notify::emit(event("none"), None, false);
    assert!(summary().is_empty());
    assert!(!notify::note_run_opened("r"));
    assert!(notify::flush(None, false, &forever));

    let world = World::new();
    let notifier = install(world.notifier(1));
    let what = Occurrence {
        repository: "repo",
        ident: "sent",
        title: "t",
        ..Occurrence::default()
    };
    notify::emit(event("installed"), Some("run-1"), false);
    notify::send("step_done", &what, Some("run-1"), false);
    notify::send("no_such_event", &what, Some("run-1"), false);
    assert!(notify::flush(Some(30.0), false, &forever));
    assert_eq!(summary(), [(SENT, 2)]);
    assert_eq!(notifier.counts(), summary());
    assert_eq!(world.lines(Some("run-1")).len(), 2);
    uninstall();
    assert!(installed().is_none());
}
