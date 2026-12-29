//! The operation of the end of a Codex worker's job and of the landing of its commits: `jobcodex.run`, a
//! list of `[NAME, ARG, ...]`. `rust/parity/components/controller/adapters/job_codex_wrappers.py` is the
//! Python side and describes the calls.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::codex_landing::Watched;
use super::contract::dict;
use super::functional::{answered, field, items, number, optional, string, Answer};
use super::functional_run::{path, shell};
use super::job_record::Stepping;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{self as tree, TreeError};
use crate::gitrepo::Runner;
use crate::job::{self, JobError, JobProcesses, Recovered, Site};
use crate::review::ReviewError;
use crate::runtime::{self, Raised};
use crate::value::{dumps, loads, Value};
use crate::worker::{
    capture_worker_process, scan_recorded_owned_processes, LivenessAssessment, OwnedProcess, PROC,
};

pub(super) const OPS: &[(&str, Op)] = &[("jobcodex.run", run)];

/// The clock of a call, which tells each reading and runs the script that the case has for it.
pub(super) struct Told<'a> {
    pub(super) clock: &'a Stepping,
    pub(super) at: &'a dyn Fn(&str),
    pub(super) scripts: RefCell<std::slice::Iter<'a, Value>>,
}

impl Clock for Told<'_> {
    fn now_unix_seconds(&self) -> i64 {
        (self.at)("clock");
        if let Some(Value::Str(script)) = self.scripts.borrow_mut().next() {
            assert!(shell(script).is_ok(), "the script failed: {script}");
        }
        self.clock.now_unix_seconds()
    }
}

/// The subcommand of a Git command.
pub(super) fn subcommand(argv: &[OsString]) -> String {
    let mut words = argv.iter().skip(1).map(|word| word.to_string_lossy());
    while let Some(word) = words.next() {
        match &*word {
            "-C" | "-c" => drop(words.next()),
            word if word.starts_with('-') => {}
            word => return format!("git {word}"),
        }
    }
    "git".to_owned()
}

fn wrong<T>(what: &str) -> Result<T, BadRequest> {
    Err(BadRequest(what.to_owned()))
}

struct Scene {
    clock: Stepping,
    clones: BTreeMap<String, Value>,
    processes: BTreeMap<String, Value>,
}

impl Scene {
    fn filled(&self, value: &Value) -> Result<Value, BadRequest> {
        let fields = match value {
            Value::List(items) => {
                let items = items.iter().map(|item| self.filled(item));
                return Ok(Value::List(items.collect::<Result<_, _>>()?));
            }
            Value::Dict(fields) => fields,
            other => return Ok(other.clone()),
        };
        if let [(key, Value::Str(name))] = fields.as_slice() {
            let found = match key.as_str() {
                "clone" => self.clones.get(name),
                "process" => self.processes.get(name),
                "pid" => self.processes.get(name).and_then(|found| found.get("pid")),
                _ => None,
            };
            if let Some(found) = found {
                return Ok(found.clone());
            }
        }
        let fields = fields
            .iter()
            .map(|(key, item)| Ok((key.clone(), self.filled(item)?)));
        Ok(Value::Dict(fields.collect::<Result<_, BadRequest>>()?))
    }

    fn on_disk(runtime: &Value, job: &Value) -> Result<Value, BadRequest> {
        let file = path(runtime)?.join(format!("jobs/{}.json", text(job)?));
        job::read_job_record(&file).ok_or_else(|| BadRequest(format!("no record {file:?}")))
    }

    fn record(&self, value: &Value) -> Result<Value, BadRequest> {
        match value.get("disk") {
            None => self.filled(value),
            Some(place) => match items(place)? {
                [runtime, job] => Self::on_disk(runtime, job),
                _ => wrong("disk is [RUNTIME, JOB]"),
            },
        }
    }

    fn shown(&self, value: Value) -> Value {
        let mut value = match value {
            Value::Dict(fields) => {
                let shown = |(key, item): (String, Value)| {
                    let is_dict = matches!(item, Value::Dict(_));
                    let item = match key.as_str() {
                        "guard" if is_dict => string("<GUARD>"),
                        "current" if is_dict => string("<CONTEXT>"),
                        "recorded" if is_dict => string("<PROCESS>"),
                        _ => self.shown(item),
                    };
                    (key, item)
                };
                return Value::Dict(fields.into_iter().map(shown).collect());
            }
            Value::List(items) => {
                return Value::List(items.into_iter().map(|item| self.shown(item)).collect())
            }
            other => other,
        };
        for (name, process) in &self.processes {
            let (pid, ticks) = (field(process, "pid"), field(process, "start_ticks"));
            if matches!(value, Value::Int(_)) && value == *pid {
                return string(format!("<{name}>"));
            }
            if matches!(value, Value::Int(_)) && value == *ticks {
                return string(format!("<{name} ticks>"));
            }
            if let (Value::Str(text), Value::Int(pid)) = (&value, pid) {
                value = string(replaced_word(text, pid, &format!("<{name}>")));
            }
        }
        value
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Answer {
        match (name, args) {
            ("sh", [script]) => shell(text(script)?),
            ("prepare", [key, root, runtime, job, base]) => {
                let layout = WorkerLayout::new(&path(runtime)?, path(job)?);
                let options = tree::Options {
                    workflow_metadata: true,
                    ..tree::Options::default()
                };
                let interrupts = Interrupts::never();
                let made = tree::prepare(&path(root)?, &layout, text(base)?, &options, &interrupts);
                let made = made.map_err(|error| match error {
                    TreeError::Raised(error) => ReviewError::Raised(error),
                    other => panic!("the clone was not made: {other:?}"),
                })?;
                self.clones.insert(text(key)?.to_owned(), made.to_value());
                Ok(Value::None)
            }
            ("spawn", [key, script]) => {
                let printed = shell(text(script)?)?;
                let pid = text(&printed)?.trim().parse();
                let pid = pid.map_err(|_| BadRequest(format!("no process id: {printed:?}")))?;
                let process = capture_worker_process(Path::new(PROC), pid).to_dict();
                self.processes.insert(text(key)?.to_owned(), process);
                Ok(Value::None)
            }
            ("gone", [key]) => {
                let process = self.processes.get(text(key)?).unwrap_or(&Value::None);
                Ok(Value::Bool(is_gone(number(field(process, "pid"))?)))
            }
            ("show", [runtime, job]) => {
                let log = path(runtime)?.join(format!("jobs/{}/events.jsonl", text(job)?));
                let log = std::fs::read_to_string(log).unwrap_or_default();
                let events = log.lines().map(|line| loads(line).expect("an event"));
                let events = Value::List(events.collect());
                let record = Self::on_disk(runtime, job)?;
                Ok(dict(vec![("record", record), ("events", events)]))
            }
            ("end_group", [record, options]) => {
                let (clock, interrupts) = (&self.clock, Interrupts::never());
                let site = Site::new(Path::new("/managed"), Path::new("/"), clock, &interrupts);
                let record = self.record(record)?;
                let scan = |record: &Value| scan(options, record);
                let processes = JobProcesses {
                    on: &job::Processes::system(),
                    scan: &scan,
                    guidance: &guidance,
                };
                job::end_group(&record, &processes, &site)?;
                Ok(Value::None)
            }
            ("settle_credentials", [record, runtime]) => {
                job::settle_credentials(&self.record(record)?, &path(runtime)?)?;
                Ok(Value::None)
            }
            ("settle_worker_dir", [runtime, job, keep]) => {
                let left = job::settle_worker_dir(&path(runtime)?, text(job)?, keep.truthy());
                Ok(optional(left))
            }
            ("clone", [runtime, record]) => {
                let (runtime, record) = (path(runtime)?, self.record(record)?);
                let mut named = record.clone();
                let is_named = job::name_kept_clone(&mut named, &runtime, None)?;
                Ok(dict(vec![
                    ("path", optional(job::clone_path(&record, &runtime)?)),
                    (
                        "standing",
                        optional(job::standing_clone_path(&record, &runtime)?),
                    ),
                    ("named", Value::Bool(is_named)),
                    ("evidence", field(&named, "reconciliation_evidence").clone()),
                ]))
            }
            ("with_kept_clone", [runtime, record, evidence]) => {
                let evidence = Some(evidence).filter(|it| !matches!(it, Value::None));
                let record = self.record(record)?;
                let named = job::with_kept_clone(evidence, &record, &path(runtime)?)?;
                Ok(named.unwrap_or(Value::None))
            }
            ("refusal_evidence", [block, clone]) => {
                let clone = super::functional::optional_text(clone)?;
                Ok(job::landing_refusal_evidence(block, clone.as_deref())?)
            }
            ("landing_evidence", [evidence, record, found]) => {
                let found = match found {
                    Value::None => None,
                    found => match items(found)? {
                        [is_refused, clone] => Some(Recovered {
                            is_refused: is_refused.truthy(),
                            clone: super::functional::optional_text(clone)?,
                        }),
                        _ => return Ok(wrong("found is [REFUSED, CLONE]")?),
                    },
                };
                let evidence = evidence.clone();
                Ok(job::with_landing_evidence(evidence, record, found.as_ref()))
            }
            ("stops", [call, options]) => self.stops(items(call)?, options),
            (name, [args @ .., options]) => self.act(name, args, options, &|_| ()),
            _ => Ok(wrong(name)?),
        }
    }

    /// The calls that run Git.
    fn act(&self, name: &str, args: &[Value], options: &Value, at: &dyn Fn(&str)) -> Answer {
        let [root, runtime, subject] = args else {
            return Ok(wrong(name)?);
        };
        let (root, runtime_root) = (path(root)?, path(runtime)?);
        let watched = Watched::new(options)?;
        let runners = |ceiling: &Path, fetch: bool| -> Box<Runner<'_>> {
            let run = watched.runner(ceiling, fetch);
            Box::new(move |argv| {
                at(&subcommand(argv));
                run(argv)
            })
        };
        let clock = Told {
            clock: &self.clock,
            at,
            scripts: RefCell::new(match field(options, "clock") {
                Value::None => [].iter(),
                scripts => items(scripts)?.iter(),
            }),
        };
        let site = Site {
            managed_root: &root,
            runtime_root: &runtime_root,
            clock: &clock,
            interrupts: &Interrupts::never(),
            runners: &runners,
        };
        let mut record = Value::None;
        if name != "delete_ref" {
            record = self.record(subject)?;
            if subject.get("disk").is_none() {
                let file = format!("jobs/{}.json", text(field(&record, "job_id"))?);
                runtime::write_json(&runtime_root, file, &record).map_err(ReviewError::from)?;
            }
        }
        let landing = |record: &Value| field(field(record, "codex_worker"), "landing").clone();
        let answer = match name {
            "delete_ref" => Value::Bool(job::delete_landing_ref(&site, text(subject)?)?),
            "land" => {
                let breach = field(options, "breach").truthy();
                let goes_on = job::land_and_record(&site, &mut record, breach)?;
                dict(vec![
                    ("goes_on", Value::Bool(goes_on)),
                    ("landing", landing(&record)),
                ])
            }
            "apply" => {
                let found = job::apply_landing(&site, &mut record)?;
                dict(vec![
                    ("refused", Value::Bool(found.is_refused)),
                    ("clone", optional(found.clone)),
                    ("landing", landing(&record)),
                ])
            }
            "reconcile" => {
                let done = reconcile(&site, record, options)?;
                dict(vec![
                    ("status", field(&done, "status").clone()),
                    ("evidence", field(&done, "reconciliation_evidence").clone()),
                    ("landing", landing(&done)),
                ])
            }
            other => wrong(other)?,
        };
        let is_plain = !field(options, "commands").truthy();
        Ok(if is_plain {
            answer
        } else {
            watched.answer(options, vec![("answer", answer)])
        })
    }

    fn stops(&self, call: &[Value], options: &Value) -> Answer {
        let live = path(field(options, "live"))?;
        let copies = live.with_file_name("copies");
        let (live, copies) = (path_text(&live), path_text(&copies));
        let points = RefCell::new(Vec::new());
        let wanted = match options.get("points") {
            Some(Value::List(wanted)) => Some(wanted),
            _ => None,
        };
        let at = |label: &str| {
            let is_wanted = |wanted: &&Value| matches!(wanted, Value::Str(it) if it == label);
            if label != "the end" && wanted.is_some_and(|all| !all.iter().any(|it| is_wanted(&it)))
            {
                return;
            }
            let number = points.borrow().len();
            let script = format!("mkdir -p '{copies}' && cp -a '{live}' '{copies}/{number}'");
            assert!(shell(&script).is_ok(), "the copy failed");
            points.borrow_mut().push(label.to_owned());
        };
        let [name, args @ .., call_options] = call else {
            return Ok(wrong("stops takes a call")?);
        };
        match self.act(text(name)?, args, call_options, &at).map_or_else(
            |failure| answered(Err(failure)),
            |_| Ok(("ok", Value::None)),
        )? {
            ("ok", _) => {}
            ("refused", refusal) => at(text(field(&refusal, "class"))?),
            (_, raised) => at(text(&raised)?.split(':').next().unwrap_or_default()),
        }
        at("the end");
        let (root, runtime, job) = (&args[0], &args[1], field(options, "job"));
        let subject = dict(vec![(
            "disk",
            Value::List(vec![runtime.clone(), job.clone()]),
        )]);
        let empty = dict(vec![]);
        let after = options.get("after").unwrap_or(&empty);
        let mut lines = Vec::new();
        for (number, label) in points.take().iter().enumerate() {
            shell(&format!(
                "rm -rf '{live}' && mv '{copies}/{number}' '{live}'"
            ))?;
            let mut record = Self::on_disk(runtime, job)?;
            let block = |record: &Value, key: &str| {
                field(field(field(record, "codex_worker"), "landing"), key).clone()
            };
            let status = field(&record, "status").clone();
            let before = Value::List(vec![status.clone(), block(&record, "outcome")]);
            if matches!(&status, Value::Str(it) if job::NON_TERMINAL_STATUSES.contains(&it.as_str()))
            {
                let args = [root.clone(), runtime.clone(), subject.clone()];
                let done = self.act("reconcile", &args, after, &|_| ());
                match done.map_or_else(|it| answered(Err(it)), |_| Ok(("ok", Value::None)))? {
                    ("ok", _) => {}
                    ("refused", refusal) => lines.push(format!(
                        "{}: {}",
                        text(field(&refusal, "class"))?,
                        text(field(&refusal, "message"))?
                    )),
                    (_, raised) => lines.push(text(&raised)?.to_owned()),
                }
                record = Self::on_disk(runtime, job)?;
            }
            let mut facts = vec![field(&record, "status").clone()];
            let keys = ["outcome", "cause", "moved", "clone_kept", "ref_left"];
            facts.extend(keys.map(|key| block(&record, key)));
            facts.push(field(field(&record, "reconciliation_evidence"), "code").clone());
            let line = |value: &Value| dumps(value).expect("plain values");
            let looked = shell(text(field(options, "look"))?)?;
            lines.push(format!(
                "{label} {} -> {} {}",
                line(&before),
                line(&Value::List(facts)),
                text(&looked)?
            ));
        }
        Ok(string(lines.join("\n")))
    }
}

/// `re.sub(r"\bWORD\b", new, text)` for a number.
fn replaced_word(text: &str, word: &str, new: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut out, mut from) = (String::new(), 0);
    for (at, _) in text.match_indices(word) {
        let before = text[..at].chars().next_back().is_some_and(is_word);
        let after = text[at + word.len()..].chars().next().is_some_and(is_word);
        if !before && !after {
            out += &text[from..at];
            out += new;
            from = at + word.len();
        }
    }
    out + &text[from..]
}

fn is_gone(pid: i64) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return true;
        };
        let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
        if state.starts_with(['Z', 'X']) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

pub(super) fn guidance(found: &LivenessAssessment) -> job::Result<String> {
    Ok(format!("<GUIDANCE for {}>", found.row))
}

/// What the case says that a look finds, else a look at the processes.
pub(super) fn scan(options: &Value, record: &Value) -> job::Result<(Vec<OwnedProcess>, bool)> {
    if let Some(Value::List(stated)) = options.get("scan") {
        let entry = |entry: &Value| OwnedProcess {
            pid: PyInt::from_i64(number(field(entry, "pid")).expect("a process id")),
            start_ticks: field(entry, "start_ticks").clone(),
            source: field(entry, "source").clone(),
            cmdline: field(entry, "cmdline").clone(),
        };
        let entries = items(&stated[0]).expect("a list of processes");
        return Ok((entries.iter().map(entry).collect(), stated[1].truthy()));
    }
    let tag = match field(record, "ownership_tag") {
        Value::Str(tag) if !tag.is_empty() => Some(tag.as_str()),
        _ => None,
    };
    let owned = match field(field(record, "worker_state"), "owned_processes") {
        Value::List(owned) => owned.as_slice(),
        _ => &[],
    };
    let anchor = field(record, "worker_anchor");
    Ok(scan_recorded_owned_processes(
        tag,
        field(record, "worker_process"),
        anchor,
        owned,
    )?)
}

fn reconcile(site: &Site, record: Value, options: &Value) -> job::Result<Value> {
    let quiet = dict(vec![(
        "scan",
        Value::List(vec![Value::List(vec![]), Value::Bool(true)]),
    )]);
    let of = if options.get("scan").is_some() {
        options
    } else {
        &quiet
    };
    let scan = |record: &Value| scan(of, record);
    let processes = JobProcesses {
        on: &job::Processes::system(),
        scan: &scan,
        guidance: &guidance,
    };
    let finished = dict(vec![
        ("status", string("FINISHED")),
        ("transition_verified", Value::Bool(true)),
    ]);
    let mut record = record;
    if let Value::Dict(fields) = &mut record {
        crate::workflow_contract::set(fields, "protocol", dict(vec![]));
    }
    job::reconcile_codex_worker(site, record, &processes, |mut record| {
        if let Value::Str(text) = field(options, "judge_fails") {
            let error = WorkflowError::builtin("RuntimeError", text.as_str());
            return Err(JobError::Raised(error));
        }
        let time = string(site.clock.utc_now_stamp());
        let judged = options.get("judged").unwrap_or(&finished);
        if let (Value::Dict(record), Value::Dict(judged)) = (&mut record, judged) {
            for (key, value) in judged {
                crate::workflow_contract::set(record, key, value.clone());
            }
            crate::workflow_contract::set(record, "reconciled_at", time.clone());
            crate::workflow_contract::set(record, "updated_at", time);
        }
        let id = field(&record, "job_id")
            .py_str()
            .map_err(Raised::Exception)?;
        let details = job::reconciled_details(&record);
        let root = site.runtime_root;
        job::persist(root, &id, &mut record, "reconciled", &details, site.clock)?;
        Ok(record)
    })
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    let mut scene = Scene {
        clock: Stepping::new()?,
        clones: BTreeMap::new(),
        processes: BTreeMap::new(),
    };
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return wrong("a call has a name");
        };
        let (kind, value) = answered(scene.call(text(name)?, args))?;
        answers.push(dict(vec![(kind, scene.shown(value))]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
