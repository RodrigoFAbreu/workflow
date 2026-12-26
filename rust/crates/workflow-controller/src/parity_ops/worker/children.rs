//! Sequences of sweeps, ownership scans and kills over one `/proc` tree that changes between
//! them. No signal is sent and no process is reaped: the calls are only noted.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::worker::{
    ExcludedDaemon, LaunchChildren, OwnedProcess, Ownership, Reaper, WorkerProcess,
};

pub(super) const CALLS: &[(&str, Call)] = &[
    ("reaping", reaping),
    ("ownership", ownership),
    ("end_recorded_process", end_recorded_process),
    ("kill_drained_group", |a| {
        let mut sent = Vec::new();
        for pgid in list(arg(a, 0)?)? {
            let pgid = match pgid {
                Value::Str(word) if word == "own" => int_value(&own_group()?),
                pgid => pgid.clone(),
            };
            let note = |group: i32| {
                sent.push(Value::int(group.into()));
                Ok(())
            };
            if let Err(e) = worker::kill_if_signalable(&pgid, note) {
                return Ok(Err(e.into()));
            }
        }
        Ok(Ok(Value::List(sent)))
    }),
    ("carries_tag", |a| {
        in_tree(a, |root| {
            let carries = worker::carries_tag(root, pid(arg(a, 1)?)?, arg_text(a, 2)?);
            Ok(Ok(Value::Bool(carries)))
        })
    }),
    ("catches_sigusr1", |a| {
        in_tree(a, |root| {
            let catches = worker::catches_sigusr1(root, pid(arg(a, 1)?)?);
            Ok(Ok(Value::Bool(catches)))
        })
    }),
];

pub(super) fn pid(value: &Value) -> Result<i32, BadRequest> {
    let small = int_of(value).and_then(|n| n.to_i64());
    small
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| BadRequest(format!("not an id: {value:?}")))
}

fn pids(value: &Value) -> Result<Vec<i32>, BadRequest> {
    list(value)?.iter().map(pid).collect()
}

/// `[[id, start ticks], ...]`.
fn pairs(value: &Value) -> Result<BTreeMap<i32, Option<PyInt>>, BadRequest> {
    let pair = |item: &Value| match list(item)? {
        [id, start] => Ok((pid(id)?, ticks(start)?)),
        _ => Err(BadRequest("expected [id, start ticks]".to_owned())),
    };
    list(value)?.iter().map(pair).collect()
}

fn known(value: &Value) -> Result<BTreeMap<i32, PyInt>, BadRequest> {
    let items = pairs(value)?.into_iter();
    Ok(items.filter_map(|(id, start)| Some((id, start?))).collect())
}

fn shown_pairs<T>(items: &BTreeMap<i32, T>, show: impl Fn(&T) -> Value) -> Value {
    let pair = |(id, item): (&i32, &T)| Value::List(vec![Value::int((*id).into()), show(item)]);
    Value::List(items.iter().map(pair).collect())
}

fn numbers_of(ids: impl IntoIterator<Item = i32>) -> Value {
    Value::List(ids.into_iter().map(|id| Value::int(id.into())).collect())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
}

/// What stands in for the kernel's `waitpid`.
#[derive(Default)]
pub(super) struct Waits {
    asked: BTreeSet<i32>,
    ended: BTreeSet<i32>,
    /// Children that somebody else reaped.
    lost: BTreeSet<i32>,
}

struct Sweeps {
    tree: Tree,
    reaper: Arc<Reaper>,
    waits: Arc<Mutex<Waits>>,
    launches: BTreeMap<String, LaunchChildren>,
    results: Vec<Value>,
}

/// A reaper over `tree` that only notes what it would wait for.
pub(super) fn noting(tree: &Tree) -> (Arc<Reaper>, Arc<Mutex<Waits>>) {
    let waits = Arc::new(Mutex::new(Waits::default()));
    let noted = Arc::clone(&waits);
    let reap = move |pid| {
        let mut waits = noted.lock().unwrap();
        waits.asked.insert(pid);
        if waits.lost.contains(&pid) {
            return Err(io::Error::from_raw_os_error(10));
        }
        Ok(waits.ended.contains(&pid))
    };
    (Reaper::new(&tree.root, Box::new(reap)), waits)
}

/// `reaping(entries, steps)`: the state after each step.
fn reaping(a: &Args) -> Result<Answer, BadRequest> {
    let mut tree = Tree::new()?;
    tree.add(arg(a, 0)?)?;
    let (reaper, waits) = noting(&tree);
    let mut sweeps = Sweeps {
        tree,
        reaper,
        waits,
        launches: BTreeMap::new(),
        results: Vec::new(),
    };
    sweeps.run(list(arg(a, 1)?)?)?;
    Ok(Ok(Value::List(sweeps.results)))
}

impl Sweeps {
    fn run(&mut self, steps: &[Value]) -> Result<(), BadRequest> {
        for step in steps {
            let [name, rest @ ..] = list(step)? else {
                return Err(BadRequest("an empty step".to_owned()));
            };
            let answer = self.step(text(name)?, rest)?;
            let idle_reaper = self.reaper.snapshot().idle_reaper;
            // It has looked at least once when it stops.
            self.reaper.stop_idle_reaper(Duration::from_secs(10));
            let asked = std::mem::take(&mut self.waits.lock().unwrap().asked);
            let state = self.reaper.snapshot();
            let optional = |n: &Option<PyInt>| n.as_ref().map_or(Value::None, int_value);
            self.results.push(dict([
                ("answer", answer),
                ("adopted", shown_pairs(&state.adopted, int_value)),
                ("foreign_born", shown_pairs(&state.foreign_born, int_value)),
                (
                    "launch_children",
                    shown_pairs(&state.launch_children, optional),
                ),
                (
                    "excluded",
                    shown_pairs(&state.excluded, |n| Value::int((*n).into())),
                ),
                ("waited", numbers_of(asked)),
                ("idle_reaper", Value::Bool(idle_reaper)),
            ]));
        }
        Ok(())
    }

    fn step(&mut self, name: &str, rest: &[Value]) -> Result<Value, BadRequest> {
        let set = |value| Ok::<BTreeSet<i32>, BadRequest>(pids(value)?.into_iter().collect());
        match (name, rest) {
            ("tree", [entries]) => self.tree.add(entries)?,
            ("ended", [ids]) => self.waits.lock().unwrap().ended = set(ids)?,
            ("lost", [ids]) => self.waits.lock().unwrap().lost = set(ids)?,
            ("plant", [adopted, foreign]) => self.reaper.plant(known(adopted)?, known(foreign)?),
            ("sweep", [exclude, baseline, Value::Bool(force)]) => {
                let (exclude, baseline) = (pairs(exclude)?, set(baseline)?);
                self.reaper.collect_children(&exclude, &baseline, *force);
            }
            ("reap", []) => self.reaper.reap_adopted(),
            ("killed", [baseline, group, others]) => {
                let (baseline, others) = (set(baseline)?, pids(others)?);
                self.reaper
                    .reap_killed_children(&baseline, pid(group)?, &others);
            }
            ("own_children", []) => return Ok(numbers_of(self.reaper.own_children())),
            ("direct_children", [of]) => {
                let of = match of {
                    Value::None => None,
                    of => Some(pid(of)?),
                };
                let children = self.reaper.direct_children(of);
                return Ok(children.map_or(Value::None, numbers_of));
            }
            ("launch", [key, baseline]) => {
                let mut launch = LaunchChildren::new(&self.reaper);
                if !matches!(baseline, Value::None) {
                    launch.baseline = Some(set(baseline)?);
                }
                self.launches.insert(text(key)?.to_owned(), launch);
            }
            ("add", [key, id, start]) => self.launch(key)?.add(pid(id)?, ticks(start)?),
            ("collect", [key]) => self.launch(key)?.collect(false),
            ("final", [key]) => drop(self.launches.remove(text(key)?)),
            ("excluding", [id, steps]) => {
                let (id, steps) = (pid(id)?, list(steps)?);
                let reaper = Arc::clone(&self.reaper);
                let spawn = || Ok::<_, BadRequest>(id);
                reaper.exclude_from_reaping(spawn, |id| *id, |_| self.run(steps))??;
            }
            _ => return Err(BadRequest(format!("unknown step {name} {rest:?}"))),
        }
        Ok(Value::None)
    }

    fn launch(&mut self, key: &Value) -> Result<&mut LaunchChildren, BadRequest> {
        let missing = || BadRequest(format!("no launch {key:?}"));
        self.launches.get_mut(text(key)?).ok_or_else(missing)
    }
}

/// `ownership(settings, steps)`: each step `[name, entries]` changes the tree, then scans or
/// notes whom `end_outside_group` would kill.
fn ownership(a: &Args) -> Result<Answer, BadRequest> {
    let settings = arg(a, 0)?;
    let get = |name: &str| settings.get(name).unwrap_or(&Value::None);
    let optional = |value: &Value| match value {
        Value::None => Ok(None),
        value => pid(value).map(Some),
    };
    let worker = WorkerProcess {
        pid: pid(get("pid"))?,
        pgid: optional(get("pgid"))?,
        start_ticks: ticks(get("start_ticks"))?,
        context: ProcessContext::default(),
    };
    let (tag, anchor) = (text(get("tag"))?, optional(get("anchor"))?);
    let mut ownership = match get("recorded") {
        Value::None => {
            let baseline = pids(get("baseline"))?.into_iter().collect();
            let adopting = matches!(get("adopting"), Value::Bool(true));
            Ownership::new(tag, &worker, anchor, baseline, adopting)
        }
        recorded => {
            let recorded = list(recorded)?;
            let owned =
                worker::recorded_ownership(Some(tag), &worker, anchor, recorded, get("seen_count"));
            match owned {
                Ok(owned) => owned,
                Err(e) => return Ok(Err(e)),
            }
        }
    };
    let mut tree = Tree::new()?;
    let (reaper, _) = noting(&tree);
    let mut results = Vec::new();
    for step in list(arg(a, 1)?)? {
        let [name, entries] = list(step)? else {
            return Err(BadRequest("expected [name, entries]".to_owned()));
        };
        tree.add(entries)?;
        match text(name)? {
            "scan" => ownership.scan(&reaper),
            "kill" => {
                let mut killed = Vec::new();
                let note = |pid| {
                    killed.push(pid);
                    Ok(true)
                };
                ownership
                    .end_outside_with(&tree.root, note)
                    .map_err(failed)?;
                results.push(numbers_of(killed));
                continue;
            }
            other => return Err(BadRequest(format!("unknown step {other}"))),
        }
        let dicts =
            |items: &[OwnedProcess]| Value::List(items.iter().map(OwnedProcess::to_dict).collect());
        let excluded = ownership.excluded_entries();
        results.push(dict([
            ("entries", dicts(&ownership.entries())),
            (
                "excluded",
                Value::List(excluded.iter().map(ExcludedDaemon::to_dict).collect()),
            ),
            ("sample", dicts(ownership.sample())),
            ("seen_count", ownership.seen_count()),
            (
                "outside_group",
                numbers_of(ownership.outside_group().to_vec()),
            ),
            ("verifiable", Value::Bool(ownership.verifiable())),
            (
                "adopted",
                shown_pairs(&reaper.snapshot().adopted, int_value),
            ),
        ]));
    }
    Ok(Ok(Value::List(results)))
}

/// `[whether it is gone, the ids that got a signal]`. The signal fails with `errno` unless that
/// is null, and ends nothing.
fn end_recorded_process(a: &Args) -> Result<Answer, BadRequest> {
    in_tree(a, |root| {
        let errno = match arg(a, 2)? {
            Value::None => None,
            errno => Some(pid(errno)?),
        };
        let mut killed = Vec::new();
        let kill = |pid| {
            killed.push(pid);
            errno.map_or(Ok(()), |n| Err(io::Error::from_raw_os_error(n)))
        };
        let gone = worker::end_recorded_with(root, arg(a, 1)?, Duration::ZERO, kill);
        Ok(gone
            .map(|gone| Value::List(vec![Value::Bool(gone), numbers_of(killed)]))
            .map_err(Raised::from))
    })
}
