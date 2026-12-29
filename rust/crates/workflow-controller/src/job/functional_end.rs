//! What a finished run of the functional tester means: the stops at which nothing is recorded, then one
//! result per flow handed to the Workflow, and the findings.

use std::path::Path;

use workflow_core::pyfmt::os::{is_not_found, path_text, py_join, read_bytes};

use super::functional_job::{
    ended_with, End, Job, FUNCTIONAL_FAILED_CODE, FUNCTIONAL_LIMIT_CODE,
    FUNCTIONAL_STATE_CHANGED_CODE,
};
use super::own_job::{fact, items, merged, Ending};
use super::record::{optional, set};
use super::{dict, string, strings, JobError, STATUS_FAILED, STATUS_FINISHED, STATUS_INCOMPLETE};
use crate::anchor::OWNERSHIP_VAR;
use crate::errors::ControllerError;
use crate::functional_review::{
    self as fr, cut, environment_entries, Entry, HostRerun, RefusalKind, RefusedPattern,
    RerunReport, Result, ReviewError, StopFacts, ENVIRONMENT_LIMITED, GATE_FLOWS_NOT_RUNNABLE,
    GATE_ISOLATION_BREACH, GATE_RECORDING_REFUSED, GATE_RESULTS_INVALID, GATE_TESTED_BYTES_UNBOUND,
    OUTCOME_BREACH, OUTCOME_ERROR, OUTCOME_INVALID, OUTCOME_LIMIT, OUTCOME_REFUSED, OUTCOME_STALE,
    OUTCOME_UNBOUND,
};
use crate::protocol::{self, FUNCTIONAL_EVIDENCE_KIND};
use crate::protocol_decision::is_stale;
use crate::review::{run_on_host, snapshot_on_host, LaunchResult};
use crate::runtime;
use crate::value::{dumps_with, DumpOptions, Value};

/// How many differences the text of a stop names.
const SHOWN_DIFFERENCES: usize = 5;
/// How long the text of a stop is that joins the summaries of flows, in characters.
const SHOWN_SUMMARIES: usize = 600;

/// The first of the `differences`, joined.
fn first_of(differences: &[String]) -> String {
    let shown = differences.len().min(SHOWN_DIFFERENCES);
    differences[..shown].join("; ")
}

/// The texts of the list `name` among the facts of a run.
fn texts(out: &LaunchResult, name: &str) -> Vec<String> {
    let texts = items(out.get(name)).iter().filter_map(|item| match item {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    });
    texts.collect()
}

fn told<'a>(out: &'a LaunchResult, name: &str) -> Option<&'a str> {
    match out.get(name) {
        Some(Value::Str(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// The lines of the `.gitignore` that the sandbox did not take, as the run names them.
fn refused_patterns(out: &LaunchResult) -> Vec<RefusedPattern> {
    let of = |item: &Value, key| match item.get(key) {
        Some(Value::Str(text)) => text.clone(),
        _ => String::new(),
    };
    let refused = items(out.get("refused")).iter();
    refused
        .map(|item| RefusedPattern {
            pattern: of(item, "pattern"),
            reason: of(item, "reason"),
        })
        .collect()
}

/// What every end after a run says of it.
fn common_fields(out: &LaunchResult) -> Value {
    let calls = match out.get("fake_calls") {
        Some(Value::Dict(calls)) => calls.as_slice(),
        _ => &[],
    };
    let calls = calls
        .iter()
        .map(|(name, calls)| (name.clone(), Value::int(items(Some(calls)).len() as i64)));
    let list = |name| Value::List(items(out.get(name)).to_vec());
    dict(vec![
        ("detail", fact(out, "detail")),
        ("credentials", fact(out, "credentials")),
        ("sandbox", fact(out, "sandbox")),
        ("kept", Value::Bool(out.is_true("keep"))),
        ("fake_calls", Value::Dict(calls.collect())),
        ("writable", list("writable")),
        ("refused", list("refused")),
        ("tester_message", fact(out, "tester_message")),
    ])
}

fn with(mut fields: Value, more: Vec<(&str, Value)>) -> Value {
    for (key, value) in more {
        set(&mut fields, key, value);
    }
    fields
}

fn failed(fields: Value, evidence: Vec<(&str, Value)>) -> End {
    Ending::new(STATUS_FAILED, ended_with(OUTCOME_ERROR, fields), evidence).into()
}

/// The results of a run that can be recorded, with what an end says of the run.
struct Results {
    entries: Vec<Entry>,
    fields: Value,
    rerun: Option<Value>,
}

/// What a step on the way to the end gives: its value, or the end that came first.
type OrEnd<T> = Result<T, Early>;

/// The end of the job before all results are recorded.
enum Early {
    End(Box<End>),
    Failed(ReviewError),
}

impl<E: Into<ReviewError>> From<E> for Early {
    fn from(error: E) -> Self {
        Early::Failed(error.into())
    }
}

impl From<End> for Early {
    fn from(end: End) -> Self {
        Early::End(Box::new(end))
    }
}

impl Job<'_> {
    /// The end that the run `out` comes to. Nothing is recorded after a breach, for a clone that is not
    /// the candidate, or for results that cannot be read, and nothing when the Workflow's state changed
    /// meanwhile.
    pub fn conclude(&self, out: &LaunchResult, digests: Option<&protocol::Digests>) -> Result<End> {
        let end = self
            .results(out)
            .and_then(|results| self.record(results, out, digests));
        match end {
            Ok(end) => Ok(end),
            Err(Early::End(end)) => Ok(*end),
            Err(Early::Failed(error)) => Err(error),
        }
    }

    /// The result of every flow of the checklist, with those of the rerun on the host.
    fn results(&self, out: &LaunchResult) -> OrEnd<Results> {
        let job_id = self.own.job_id;
        let common = common_fields(out);
        let outcome = told(out, "outcome").unwrap_or_default();
        let sandbox = told(out, "sandbox").filter(|_| out.is_true("keep"));
        let breach = texts(out, "breach");
        if !breach.is_empty() {
            let facts = StopFacts {
                detail: &first_of(&breach),
                job_id: Some(job_id),
                sandbox,
                ..StopFacts::default()
            };
            return Err(self
                .stop(GATE_ISOLATION_BREACH, OUTCOME_BREACH, common, &facts)?
                .into());
        }
        let unbound = texts(out, "unbound");
        if !unbound.is_empty() {
            let facts = StopFacts {
                detail: &first_of(&unbound),
                head: Some(&self.candidate.head),
                sandbox,
                ..StopFacts::default()
            };
            return Err(self
                .stop(GATE_TESTED_BYTES_UNBOUND, OUTCOME_UNBOUND, common, &facts)?
                .into());
        }
        if outcome == "limit" {
            let message = told(out, "detail").unwrap_or("the tester reported a usage limit");
            let evidence = vec![
                ("code", string(FUNCTIONAL_LIMIT_CODE)),
                ("message", string(message)),
            ];
            let fields = ended_with(OUTCOME_LIMIT, common);
            let ending = Ending::new(STATUS_INCOMPLETE, fields, evidence);
            return Err(End::from(ending).into());
        }
        // A tester that ended with an error has given no results, whatever it wrote before.
        if outcome == "failed" {
            let message = told(out, "detail").unwrap_or("the tester ended with an error");
            let evidence = vec![
                ("code", string(FUNCTIONAL_FAILED_CODE)),
                ("message", string(message)),
            ];
            return Err(failed(common, evidence).into());
        }
        let output_dir = out.output_dir.as_deref().unwrap_or(Path::new(""));
        let entries = match fr::validate_results(output_dir, self.flows) {
            Ok(entries) => entries,
            Err(ReviewError::Refused(refusal)) if refusal.kind == RefusalKind::ResultsInvalid => {
                let mut detail = refusal.message;
                if let Some(said) = told(out, "tester_message") {
                    detail += &format!("; the tester's final message: {said}");
                }
                let facts = StopFacts {
                    detail: &detail,
                    sandbox,
                    ..StopFacts::default()
                };
                return Err(self
                    .stop(GATE_RESULTS_INVALID, OUTCOME_INVALID, common, &facts)?
                    .into());
            }
            Err(error) => return Err(error.into()),
        };
        let entries = self.complete(&entries, outcome == "timeout")?;
        self.rerun(entries, common)
    }

    /// The entries, with one for each flow that the tester left out. Their logs are written where the
    /// tester could not write.
    fn complete(&self, entries: &[Entry], is_late: bool) -> Result<Vec<Entry>> {
        let (runtime_root, job_id) = (self.step.writer.runtime_root, self.own.job_id);
        let folder = format!("jobs/{job_id}/functional-not-run");
        let folder = py_join(runtime_root, Path::new(&folder));
        let limit = Some(self.step.tester.timeout_seconds.into());
        let entries = fr::complete_entries(&folder, self.flows, entries, is_late, job_id, limit);
        for entry in &entries {
            if let Some(content) = &entry.log_content {
                let path = entry.log_path.strip_prefix(runtime_root);
                let path = path.unwrap_or(&entry.log_path);
                runtime::write_bytes(runtime_root, path, content).map_err(JobError::from)?;
            }
        }
        Ok(entries)
    }

    /// Runs on the host what only the sandbox kept from passing, when the setting allows it.
    fn rerun(&self, entries: Vec<Entry>, common: Value) -> OrEnd<Results> {
        let (step, job_id) = (self.step, self.own.job_id);
        let (runtime_root, interrupts) = (step.writer.runtime_root, step.interrupts);
        let is_on = step.tester.host_rerun;
        let mut block = dict(vec![("enabled", Value::Bool(is_on))]);
        if !is_on || environment_entries(&entries).is_empty() {
            return Ok(Results {
                entries,
                fields: with(common, vec![("host_rerun", block)]),
                rerun: None,
            });
        }
        let setup = fr::candidate_setup(self.candidate, interrupts)?;
        let plan = HostRerun {
            setup: setup.as_deref(),
            runtime_root,
            job_id,
            timeout_seconds: step.tester.timeout_seconds.into(),
            run: &|command| run_on_host(command, interrupts),
            snapshot: &|root, exclude| snapshot_on_host(root, exclude, interrupts),
            ownership: (OWNERSHIP_VAR, job_id),
        };
        let (entries, report) =
            fr::host_rerun(self.candidate, self.flows, &entries, &plan, interrupts)?;
        let shown = report.as_value();
        block = merged(block, shown.clone());
        let fields = with(common, vec![("host_rerun", block)]);
        let RerunReport { breach, kept, .. } = &report;
        if !breach.is_empty() {
            let detail = format!(
                "host rerun changed the real repository: {}",
                first_of(breach)
            );
            let kept = kept.as_deref().map(path_text);
            let facts = StopFacts {
                detail: &detail,
                job_id: Some(job_id),
                sandbox: kept.as_deref(),
                ..StopFacts::default()
            };
            return Err(self
                .stop(GATE_ISOLATION_BREACH, OUTCOME_BREACH, fields, &facts)?
                .into());
        }
        Ok(Results {
            entries,
            fields,
            rerun: Some(shown),
        })
    }

    fn options<'a>(&'a self, digests: Option<&'a protocol::Digests>) -> protocol::Options<'a> {
        protocol::Options {
            expected_digests: digests,
            ..protocol::Options::new(self.step.interrupts)
        }
    }

    /// Hands the results to the Workflow, when its state is still the one that the test began with.
    ///
    /// The findings are written before: a failed flow that is recorded without them is a gate that nothing
    /// opens, and a stop between the two would leave that. Findings alone are applied, then retested.
    fn record(
        &self,
        results: Results,
        out: &LaunchResult,
        digests: Option<&protocol::Digests>,
    ) -> OrEnd<End> {
        let Results {
            entries,
            fields,
            rerun,
        } = results;
        let step = self.step;
        let (root, item) = (
            step.writer.repo.root.as_path(),
            step.work_item.work_item_id.as_str(),
        );
        let run = fr::Run {
            head: &self.candidate.head,
            checklist_blob: &self.candidate.checklist_blob,
            job_id: self.own.job_id,
        };
        if let Some(identity) = self.info.state_identity.as_deref() {
            let options = self.options(digests);
            match protocol::next_action(root, Some(item), Some(identity), options) {
                Ok(_) => {}
                Err(JobError::Refused(error)) => return Ok(not_current(error, fields)),
                Err(error) => return Err(error.into()),
            }
        }
        let mut fields = fields;
        let findings = self.write_findings(&entries, run, digests)?;
        if let Some(findings) = &findings {
            set(&mut fields, "findings_path", string(&findings.path));
        }
        let mut recorded: Vec<&str> = Vec::new();
        let mut phase_after = None;
        for entry in &entries {
            match self.hand_over(entry, run, digests)? {
                Ok(phase) => phase_after = phase,
                Err(detail) => {
                    // The findings stay only when a defect was recorded.
                    if let Some(findings) = &findings {
                        if !findings.has_defect_of(&recorded) {
                            findings.take_back(root)?;
                            if let Value::Dict(items) = &mut fields {
                                items.retain(|(key, _)| key != "findings_path");
                            }
                        }
                    }
                    let fields = with(fields, vec![("recorded", strings(recorded.clone()))]);
                    let facts = StopFacts {
                        detail: &detail,
                        recorded: &recorded.join(", "),
                        ..StopFacts::default()
                    };
                    let code = GATE_RECORDING_REFUSED;
                    return Ok(self.stop(code, OUTCOME_REFUSED, fields, &facts)?);
                }
            }
            recorded.push(&entry.flow_id);
        }
        let fields = with(
            fields,
            vec![
                ("recorded", strings(recorded)),
                ("all_recorded", Value::Bool(true)),
            ],
        );
        let verdict = fr::outcome_of(&entries);
        if verdict == ENVIRONMENT_LIMITED {
            let limited = environment_entries(&entries);
            let names: Vec<&str> = limited.iter().map(|entry| entry.flow_id.as_str()).collect();
            let summaries = limited
                .iter()
                .map(|entry| format!("{}: {}", entry.flow_id, entry.summary));
            let summaries = summaries.collect::<Vec<_>>().join("; ");
            let flows = strings(names.iter().copied());
            let fields = with(fields, vec![("environment_flows", flows)]);
            let facts = StopFacts {
                detail: cut(&summaries, SHOWN_SUMMARIES),
                flows: &names,
                refused: &refused_patterns(out),
                host_rerun: rerun.as_ref(),
                ..StopFacts::default()
            };
            return Ok(self.stop(GATE_FLOWS_NOT_RUNNABLE, verdict, fields, &facts)?);
        }
        let mut ending = Ending::new(STATUS_FINISHED, ended_with(verdict, fields), vec![]);
        ending.evidence = None;
        ending.recorded = Some(optional(phase_after.as_deref()));
        Ok(ending.into())
    }

    /// Writes what the failed flows with a defect say where the Workflow wants it. `None` when there is no
    /// such flow, or no such place.
    fn write_findings(
        &self,
        entries: &[Entry],
        run: fr::Run<'_>,
        digests: Option<&protocol::Digests>,
    ) -> Result<Option<Findings>> {
        let defects = fr::defect_entries(entries);
        if defects.is_empty() {
            return Ok(None);
        }
        let root = self.step.writer.repo.root.as_path();
        let item = self.step.work_item.work_item_id.as_str();
        let text = fr::findings_text(entries, self.flows, run)?.unwrap_or_default();
        let options = self.options(digests);
        let place = protocol::resolve_artifact(root, item, "functional_review", options)?;
        let Some(path) = place.path.filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let file = py_join(root, Path::new(&path));
        let earlier = match read_bytes(&file) {
            Ok(earlier) => Some(earlier),
            Err(failed) if is_not_found(&failed.err) => None,
            Err(failed) => return Err(JobError::Raised(failed.exception(&file)).into()),
        };
        runtime::write_bytes(root, &path, text.as_bytes()).map_err(JobError::from)?;
        Ok(Some(Findings {
            path,
            earlier,
            defects: defects.iter().map(|entry| entry.flow_id.clone()).collect(),
        }))
    }

    /// Hands the result of one flow to the Workflow. Gives the phase after it, or why it was refused.
    fn hand_over(
        &self,
        entry: &Entry,
        run: fr::Run<'_>,
        digests: Option<&protocol::Digests>,
    ) -> Result<Result<Option<String>, String>> {
        let writer = &self.step.writer;
        let ran_at = writer.clock.utc_now_stamp();
        let document = fr::evidence_input(entry, run, &ran_at, &writer.identity.version);
        let answer = (|| {
            let file = format!(
                "jobs/{}/functional-evidence-{}.json",
                run.job_id, entry.flow_id
            );
            let text = dumps_with(&document, &DumpOptions::INDENT2_SORTED);
            let text = text.map_err(JobError::Raised)?;
            let path = runtime::write_bytes(writer.runtime_root, &file, text.as_bytes())?;
            protocol::record_external_result(
                &writer.repo.root,
                &self.step.work_item.work_item_id,
                FUNCTIONAL_EVIDENCE_KIND,
                &path,
                Some(&fr::run_ref(run.job_id)),
                self.options(digests),
            )
        })();
        Ok(match answer {
            Ok(answer) => match answer.refusal {
                None => Ok(answer.basis.map(|basis| basis.phase)),
                Some(refusal) => Err(format!("{}: {}", refusal.code, refusal.message)),
            },
            Err(JobError::Refused(error)) => {
                Err(format!("{}: {}", error.kind.class_name(), error.message))
            }
            Err(error) => return Err(error.into()),
        })
    }
}

/// The findings file of a run.
struct Findings {
    /// Below the target.
    path: String,
    /// What the file had before.
    earlier: Option<Vec<u8>>,
    /// The flows that it is about.
    defects: Vec<String>,
}

impl Findings {
    fn has_defect_of(&self, recorded: &[&str]) -> bool {
        self.defects
            .iter()
            .any(|flow| recorded.contains(&flow.as_str()))
    }

    /// Puts back what was there before.
    fn take_back(&self, root: &Path) -> Result<()> {
        let done = match &self.earlier {
            None => runtime::remove_file(root, &self.path),
            Some(earlier) => runtime::write_bytes(root, &self.path, earlier).map(drop),
        };
        Ok(done.map_err(JobError::from)?)
    }
}

/// The end when the Workflow does not give the answer again that the test began with.
fn not_current(error: ControllerError, fields: Value) -> End {
    if is_stale(&error) {
        let message =
            "the Workflow state changed while the tester ran; its results were discarded \
                       and the next step re-decides";
        let evidence = vec![
            ("code", string(FUNCTIONAL_STATE_CHANGED_CODE)),
            ("message", string(message)),
        ];
        let fields = ended_with(OUTCOME_STALE, fields);
        return Ending::new(STATUS_INCOMPLETE, fields, evidence).into();
    }
    let evidence = vec![
        ("code", string(error.kind.class_name())),
        ("message", string(&error.message)),
        ("evidence", Value::Dict(error.evidence)),
    ];
    failed(fields, evidence)
}
