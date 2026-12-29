//! Which processes belong to a job: the members of its worker's group, the processes of this user
//! that carry its tag, the orphans that this process adopted, and whatever was one of these
//! before and is still the same process. The worker, the anchor and recognised daemons are not
//! among them.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access::{user_id, Signal};

use super::identity::{int_value, is_vanished, list_ids, read_stat, WorkerProcess};
use super::kill::{signal_listed, unless_gone_or_refused};
use super::reaping::{id, is, own_id, Reaper};
use crate::anchor::{daemon_pattern, read_cmdline, OWNERSHIP_VAR};

use crate::value::Value;

/// How many of the processes ever owned a result lists.
pub const OWNED_PROCESS_SAMPLE: usize = 20;
/// How much of a command line is recorded, in code points.
const CMDLINE_LENGTH: usize = 200;

/// An owned process as a record has it. A damaged record can hold any number and any value: it
/// is shown as it is and matches no process.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnedProcess {
    pub pid: PyInt,
    pub start_ticks: Value,
    /// Why the last scan that found it owns it: `group`, `tag` or `adopted`.
    pub source: Value,
    /// As first read, but the first one that is not empty.
    pub cmdline: Value,
}

fn is_empty(cmdline: &Value) -> bool {
    matches!(cmdline, Value::Str(text) if text.is_empty())
}

impl OwnedProcess {
    pub fn to_dict(&self) -> Value {
        entry([
            ("pid", int_value(&self.pid)),
            ("start_ticks", self.start_ticks.clone()),
            ("source", self.source.clone()),
            ("cmdline", self.cmdline.clone()),
        ])
    }
}

/// A daemon that carries the tag or sits in the group and is not owned. It is only shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcludedDaemon {
    pub pid: i32,
    pub start_ticks: PyInt,
    /// Which of [`crate::anchor::RECOGNISED_DAEMONS`] it is.
    pub pattern: &'static str,
    pub cmdline: String,
}

impl ExcludedDaemon {
    pub fn to_dict(&self) -> Value {
        entry([
            ("pid", Value::int(self.pid.into())),
            ("start_ticks", int_value(&self.start_ticks)),
            ("pattern", text(self.pattern)),
            ("cmdline", text(&self.cmdline)),
        ])
    }
}

fn text(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn entry(items: [(&str, Value); 4]) -> Value {
    Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
}

/// Whether the environment of `pid` lists `tag` in its first [`OWNERSHIP_VAR`]. One that cannot
/// be read does not. An empty tag is the tag of no job.
pub(crate) fn carries_tag(proc_root: &Path, pid: i32, tag: &str) -> bool {
    if tag.is_empty() {
        return false;
    }
    let environ = std::fs::read(proc_root.join(pid.to_string()).join("environ"));
    let environ = environ.unwrap_or_default();
    let tags = environ.split(|byte| *byte == 0).find_map(|item| {
        item.strip_prefix(OWNERSHIP_VAR.as_bytes())?
            .strip_prefix(b"=")
    });
    tags.is_some_and(|tags| {
        tags.split(|byte| *byte == b':')
            .any(|t| t == tag.as_bytes())
    })
}

/// The processes of one job, as of the last [`Ownership::scan`].
#[derive(Clone, Debug)]
pub struct Ownership {
    tag: String,
    worker_pid: i32,
    worker_ticks: Option<PyInt>,
    pgid: i32,
    anchor_pid: Option<i32>,
    baseline: BTreeSet<i32>,
    adopting: bool,
    /// The numbers of the worker, its group and its anchor come from a record, and so from the
    /// namespace of the Controller that wrote it.
    is_recorded: bool,
    owned: BTreeMap<PyInt, OwnedProcess>,
    outside_group: Vec<i32>,
    excluded: BTreeMap<i32, ExcludedDaemon>,
    /// The start ticks of every process ever owned, by its id.
    seen: BTreeMap<PyInt, Vec<Value>>,
    seen_count: PyInt,
    sample: Vec<OwnedProcess>,
    verifiable: bool,
}

impl Ownership {
    /// `baseline` are the children from before the launch, and the anchor. When `adopting`, every
    /// other child of this process but the worker is an orphan of the job.
    pub fn new(
        tag: &str,
        worker: &WorkerProcess,
        anchor_pid: Option<i32>,
        baseline: BTreeSet<i32>,
        adopting: bool,
    ) -> Ownership {
        Ownership {
            tag: tag.to_owned(),
            worker_pid: worker.pid,
            worker_ticks: worker.start_ticks.clone(),
            pgid: worker.pgid.filter(|id| *id != 0).unwrap_or(worker.pid),
            anchor_pid,
            baseline,
            adopting,
            is_recorded: false,
            owned: BTreeMap::new(),
            outside_group: Vec::new(),
            excluded: BTreeMap::new(),
            seen: BTreeMap::new(),
            seen_count: PyInt::from_u64(0),
            sample: Vec::new(),
            verifiable: true,
        }
    }

    /// The processes of a job whose worker another Controller started (`_recorded_ownership`):
    /// `recorded` were owned, and only that Controller could adopt. Start ticks that Python
    /// cannot hash are its `TypeError`.
    pub fn recorded(
        tag: &str,
        worker: &WorkerProcess,
        anchor_pid: Option<i32>,
        recorded: impl IntoIterator<Item = OwnedProcess>,
        seen_count: Option<PyInt>,
    ) -> Result<Ownership, WorkflowError> {
        let mut ownership = Ownership::new(tag, worker, anchor_pid, BTreeSet::new(), false);
        ownership.is_recorded = true;
        for process in recorded {
            let ticks = &process.start_ticks;
            if matches!(ticks, Value::List(_) | Value::Dict(_)) {
                let what = ticks.type_name();
                return Err(WorkflowError::builtin(
                    "TypeError",
                    format!("cannot use 'tuple' as a set element (unhashable type: '{what}')"),
                ));
            }
            ownership.first_seen(&process.pid, ticks);
            if ownership.sample.len() < OWNED_PROCESS_SAMPLE {
                ownership.sample.push(process.clone());
            }
            ownership.owned.insert(process.pid.clone(), process);
        }
        if let Some(count) = seen_count {
            ownership.seen_count = count;
        }
        Ok(ownership)
    }

    /// Count the process unless it was counted before: whether it was not.
    fn first_seen(&mut self, pid: &PyInt, start_ticks: &Value) -> bool {
        let known = self.seen.entry(pid.clone()).or_default();
        let new = !known.contains(start_ticks);
        if new {
            known.push(start_ticks.clone());
            self.seen_count = self.seen_count.plus_one();
        }
        new
    }

    /// Look at every process of this user in the `/proc` of `reaper`, which also gets the adopted
    /// ones to reap. When `/proc` cannot be listed the owned processes stay as they were.
    pub fn scan(&mut self, reaper: &Reaper) {
        let root = reaper.proc_root();
        let Ok(names) = list_ids(root) else {
            self.verifiable = false;
            return;
        };
        let uid = user_id();
        let own = own_id();
        // In the `/proc` of another namespace a number of ours names somebody else. The tag still
        // finds the processes of the job.
        let numbers_own = reaper.numbers_own_namespace();
        let is_comparable = numbers_own || self.is_recorded;
        let mut found = BTreeMap::new();
        let mut outside = Vec::new();
        self.verifiable = true;
        for name in names {
            let Some(pid) = id(&name) else { continue };
            // A recorded number may be of either namespace. Who has the tag is not left out for it.
            let is_tagged = !numbers_own && carries_tag(root, pid, &self.tag);
            let is_anchor = is_comparable && Some(pid) == self.anchor_pid && !is_tagged;
            if (numbers_own && pid == own) || is_anchor {
                continue;
            }
            let key = PyInt::from_i64(pid.into());
            let directory = root.join(&name);
            let stat = match std::fs::metadata(&directory) {
                Ok(owner) if owner.uid() != uid => continue,
                Ok(_) => read_stat(&directory.join("stat")).map_err(|_| ()),
                Err(e) if is_vanished(&e) => continue,
                Err(_) => Err(()),
            };
            let stat = match stat {
                Ok(Some(stat)) => stat,
                Ok(None) => continue,
                Err(()) => {
                    // A process of ours that cannot be judged.
                    self.verifiable = false;
                    if let Some(known) = self.owned.remove(&key) {
                        found.insert(key, known);
                    }
                    continue;
                }
            };
            let is_worker = |ticks: &PyInt| *ticks == stat.start_ticks;
            if is_comparable
                && pid == self.worker_pid
                && (self.worker_ticks.is_some() || !is_tagged)
                && self.worker_ticks.as_ref().is_none_or(is_worker)
            {
                continue;
            }
            let adopted = numbers_own
                && self.adopting
                && is(&stat.ppid, own)
                && !self.baseline.contains(&pid);
            if adopted {
                reaper.record_adopted(pid, &stat);
            }
            if stat.has_ended() {
                continue;
            }
            // Otherwise the id was given to another process.
            let ticks = int_value(&stat.start_ticks);
            let known = self.owned.remove(&key).filter(|p| p.start_ticks == ticks);
            let in_group = is_comparable && is(&stat.pgrp, self.pgid);
            let source = if in_group {
                text("group")
            } else if carries_tag(root, pid, &self.tag) {
                text("tag")
            } else if adopted {
                text("adopted")
            } else if let Some(known) = &known {
                known.source.clone()
            } else {
                continue;
            };
            let words = read_cmdline(root, &name);
            let cmdline: String = words.join(" ").chars().take(CMDLINE_LENGTH).collect();
            if let Some(pattern) = daemon_pattern(&words) {
                self.excluded.entry(pid).or_insert(ExcludedDaemon {
                    pid,
                    start_ticks: stat.start_ticks,
                    pattern,
                    cmdline,
                });
                continue;
            }
            let process = match known {
                Some(mut known) => {
                    known.source = source;
                    // It was read while the process started or ended.
                    if is_empty(&known.cmdline) && !cmdline.is_empty() {
                        known.cmdline = text(&cmdline);
                        self.fill_sample(&known);
                    }
                    known
                }
                None => OwnedProcess {
                    pid: key.clone(),
                    start_ticks: ticks,
                    source,
                    cmdline: text(&cmdline),
                },
            };
            if !in_group {
                outside.push(pid);
            }
            if self.first_seen(&key, &process.start_ticks)
                && self.sample.len() < OWNED_PROCESS_SAMPLE
            {
                self.sample.push(process.clone());
            }
            found.insert(key, process);
        }
        outside.sort_unstable();
        self.owned = found;
        self.outside_group = outside;
    }

    fn fill_sample(&mut self, known: &OwnedProcess) {
        let same = |p: &&mut OwnedProcess| {
            p.pid == known.pid && p.start_ticks == known.start_ticks && is_empty(&p.cmdline)
        };
        for process in self.sample.iter_mut().filter(same) {
            process.cmdline.clone_from(&known.cmdline);
        }
    }

    /// The owned processes, by id.
    pub fn entries(&self) -> Vec<OwnedProcess> {
        self.owned.values().cloned().collect()
    }

    /// The daemons that were left out, by id.
    pub fn excluded_entries(&self) -> Vec<ExcludedDaemon> {
        self.excluded.values().cloned().collect()
    }

    /// The first [`OWNED_PROCESS_SAMPLE`] that were owned, as they were first seen.
    pub fn sample(&self) -> &[OwnedProcess] {
        &self.sample
    }

    /// How many processes were ever owned.
    pub fn seen_count(&self) -> Value {
        int_value(&self.seen_count)
    }

    /// Whether the last scan could judge every process of this user.
    pub fn verifiable(&self) -> bool {
        self.verifiable
    }

    /// The owned processes that are not in the worker's group, by id.
    pub fn outside_group(&self) -> &[i32] {
        &self.outside_group
    }

    pub fn pgid(&self) -> i32 {
        self.pgid
    }

    pub fn baseline(&self) -> &BTreeSet<i32> {
        &self.baseline
    }

    /// SIGKILL every owned process outside the worker's group that is still the recorded one. The
    /// group is ended as a whole elsewhere. `false` when a signal was held back.
    pub fn end_outside_group(&self, proc_root: &Path) -> io::Result<bool> {
        self.end_outside_with(proc_root, |pid| signal_listed(proc_root, pid, Signal::Kill))
    }

    pub(crate) fn end_outside_with(
        &self,
        proc_root: &Path,
        mut kill: impl FnMut(i32) -> io::Result<bool>,
    ) -> io::Result<bool> {
        let mut all_sent = true;
        for pid in &self.outside_group {
            let stat = read_stat(&proc_root.join(pid.to_string()).join("stat"));
            let process = self.owned.get(&PyInt::from_i64((*pid).into()));
            let (Some(process), Ok(Some(stat))) = (process, stat) else {
                continue;
            };
            if process.start_ticks == int_value(&stat.start_ticks) {
                all_sent &= unless_gone_or_refused(kill(*pid), true)?;
            }
        }
        Ok(all_sent)
    }
}
