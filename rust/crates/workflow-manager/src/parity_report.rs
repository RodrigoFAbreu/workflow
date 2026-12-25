//! The parity shim's operations for the report of `compatibility`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use workflow_core::errors::WorkflowError;
use workflow_pyvalue::value::Value;

use workflow_platform::process::Interrupts;

use crate::compatibility::{self as facts, *};
use crate::install::InstallError;
use crate::installation::Installation;
use crate::parity_advice::collisions;
use crate::parity_compatibility::{bytes_path, dict, list, optional, owned_list, str};
use crate::parity_ops::{BadRequest, Op, Outcome};
use crate::release::{parse_manager_block, STATE_TEMPLATES};

const UNINTERRUPTED: &str = "nothing interrupts the shim";

pub(crate) const OPS: &[(&str, Op)] = &[
    ("compatibility.tables", |_| Ok(Outcome::Value(tables()))),
    ("compatibility.report", |args| {
        let calls = items(args.required(0, "calls")?)?;
        let results = calls.iter().map(report);
        Ok(Outcome::Value(Value::List(
            results.collect::<Result<_, _>>()?,
        )))
    }),
    ("compatibility.releases", |args| {
        let calls = items(args.required(0, "calls")?)?;
        let results = calls.iter().map(releases);
        Ok(Outcome::Value(Value::List(
            results.collect::<Result<_, _>>()?,
        )))
    }),
    ("compatibility.anywhere", |args| {
        let object = args.required(0, "object")?;
        let name = text(args.required(1, "name")?)?;
        let wanted = args.required(2, "value")?;
        Ok(Outcome::Value(Value::List(vec![
            owned_list(&keys_anywhere(object, name)),
            owned_list(&values_anywhere(object, name, wanted)),
        ])))
    }),
    ("compatibility.data", |args| {
        let target = bytes_path(text(args.required(0, "target")?)?);
        let missing = words(args.required(1, "missing")?)?;
        let findings = findings(args.required(2, "findings")?)?;
        let never = Interrupts::never();
        let holds = facts::holds_data(&target, &never).expect(UNINTERRUPTED);
        let computed = data_findings(&target, &never).expect(UNINTERRUPTED);
        Ok(Outcome::Value(dict([
            ("files", data(&data_files(&target, &missing, &findings))),
            (
                "withheld",
                Value::Bool(writes_withheld(&findings, &missing, holds)),
            ),
            (
                "computed_withheld",
                Value::Bool(writes_withheld(&computed, &missing, holds)),
            ),
            (
                "computed",
                Value::List(computed.iter().map(finding).collect()),
            ),
        ])))
    }),
];

type Checked<T> = Result<T, BadRequest>;

fn bad(what: &str) -> BadRequest {
    BadRequest(format!("expected {what}"))
}

fn items(value: &Value) -> Checked<&[Value]> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(bad("a list")),
    }
}

fn text(value: &Value) -> Checked<&str> {
    match value {
        Value::Str(text) => Ok(text),
        _ => Err(bad("a string")),
    }
}

fn words(value: &Value) -> Checked<Vec<String>> {
    let word = |item: &Value| text(item).map(str::to_owned);
    items(value)?.iter().map(word).collect()
}

/// `value.get(key)`, `None` for a missing key.
fn of<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn some_text(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

fn some_flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        _ => None,
    }
}

fn list_of(value: &Value, key: &str) -> Checked<Vec<String>> {
    match of(value, key) {
        Value::None => Ok(Vec::new()),
        list => words(list),
    }
}

fn text_map(value: &Value) -> Vec<(String, String)> {
    let Value::Dict(entries) = value else {
        return Vec::new();
    };
    let entries = entries.iter();
    entries
        .filter_map(|(k, v)| Some((k.clone(), some_text(v)?)))
        .collect()
}

fn metadata(spec: &Value) -> Checked<Option<ReleaseMetadata>> {
    if matches!(spec, Value::None) {
        return Ok(None);
    }
    let mut found = ReleaseMetadata {
        versions: list_of(spec, "versions")?,
        unreadable: text_map(of(spec, "unreadable")).into_iter().collect(),
        catalog_incomplete: some_text(of(spec, "catalog_incomplete")),
        listed: list_of(spec, "listed")?,
        ..ReleaseMetadata::default()
    };
    if let Some(listing) = some_text(of(spec, "listing")) {
        found.listing = listing;
    }
    if let Value::Dict(blocks) = of(spec, "blocks") {
        for (version, raw) in blocks {
            let block = match raw {
                Value::None => None,
                raw => Some(parse_manager_block(raw).map_err(|_| bad("a manager block"))?),
            };
            found.blocks.insert(version.clone(), block);
        }
    }
    Ok(Some(found))
}

fn item(spec: &Value) -> Checked<WorkItemFacts> {
    let named = |key: &str| text(of(spec, key)).map(str::to_owned);
    let declarations = of(spec, "declarations");
    Ok(WorkItemFacts {
        id: named("id")?,
        phase: named("phase")?,
        governing: named("governing")?,
        work_item_type: some_text(of(spec, "work_item_type")),
        parent: some_text(of(spec, "parent")),
        entry: of(spec, "entry").clone(),
        declarations: matches!(declarations, Value::Dict(_)).then(|| ItemDeclarations {
            plan_stage: stage(of(declarations, "plan_stage")),
            implementation_stage: stage(of(declarations, "implementation_stage")),
        }),
        registry_ids: list_of(spec, "registry_ids")?,
    })
}

/// The repository facts: read from a directory, or given field by field.
fn repository(spec: &Value) -> Checked<Result<RepositoryFacts, WorkflowError>> {
    let mut found = if let Some(target) = some_text(of(spec, "read")) {
        match read_repository(&bytes_path(&target), &Interrupts::never()) {
            Ok(found) => found,
            Err(error) => return Ok(Err(error)),
        }
    } else {
        let installation = match of(spec, "installation") {
            Value::None => None,
            record => Some(Installation::from_dict(record).map_err(|_| bad("a record"))?),
        };
        let templates = list_of(spec, "missing_templates")?;
        let state = of(spec, "state");
        let entries = match of(spec, "items") {
            Value::None => &[],
            found => items(found)?,
        };
        RepositoryFacts {
            target: PathBuf::from(text(of(spec, "target"))?),
            managed: some_flag(of(spec, "managed")).unwrap_or(false),
            installation,
            installation_error: some_text(of(spec, "installation_error")),
            config_default: some_text(of(spec, "config_default")),
            gate_policy_present: some_flag(of(spec, "gate_policy_present")).unwrap_or(false),
            state: (!matches!(state, Value::None)).then(|| state.clone()),
            active_work_item_id: some_text(of(spec, "active_work_item_id")),
            items: entries.iter().map(item).collect::<Checked<_>>()?,
            plan_inputs_dirs: list_of(spec, "plan_inputs_dirs")?,
            dirty: some_flag(of(spec, "dirty")),
            worktree_count: match of(spec, "worktree_count") {
                Value::Int(n) => n.parse().ok(),
                _ => None,
            },
            retirement_trailer: some_flag(of(spec, "retirement_trailer")),
            activation_trailer: some_flag(of(spec, "activation_trailer")),
            amendment_witnesses: match of(spec, "amendment_witnesses") {
                Value::None => None,
                names => Some(words(names)?),
            },
            missing_templates: STATE_TEMPLATES
                .into_iter()
                .filter(|t| templates.iter().any(|m| m == t))
                .collect(),
            holds_data: some_flag(of(spec, "holds_data")).unwrap_or(false),
            problems: list_of(spec, "problems")?,
            ..RepositoryFacts::default()
        }
    };
    if some_flag(of(spec, "options")) == Some(true) {
        found.options_for = OptionsFor(Rc::new(|release| {
            let release = release.map_or_else(|| "None".to_owned(), str::to_owned);
            vec![("--release-source".to_owned(), format!("for {release}"))]
        }));
    }
    Ok(Ok(found))
}

fn refusal(spec: &Value) -> Checked<Option<Refusal>> {
    if matches!(spec, Value::None) {
        return Ok(None);
    }
    let message = text(of(spec, "message"))?.to_owned();
    Ok(match text(of(spec, "kind"))? {
        "drift" => Some(Refusal::Drift(message)),
        "collision" => Some(Refusal::Collision {
            message,
            collisions: collisions(&list_of(spec, "details")?),
        }),
        "install" => Some(Refusal::Install(message)),
        _ => None,
    })
}

fn report(call: &Value) -> Checked<Value> {
    let inputs = of(call, "inputs");
    let writes = list_of(inputs, "writes")?;
    let paths = update_paths(&writes, &list_of(inputs, "removals")?);
    let pinned = list_of(inputs, "pinned")?;
    let refused = refusal(of(inputs, "refusal"))?;
    let metadata = metadata(of(inputs, "metadata"))?;
    let target = some_text(of(inputs, "target_version"));
    let latest = some_text(of(inputs, "latest_version"));
    let target_arg = some_text(of(inputs, "target_arg"));
    let note = some_text(of(inputs, "latest_note")).unwrap_or_default();
    let found = match repository(of(call, "facts"))? {
        Ok(found) => found,
        Err(error) => return Ok(failed(&error)),
    };
    let built = build_report(
        &found,
        &ReportInputs {
            paths: &paths,
            target_version: target.as_deref(),
            latest_version: latest.as_deref(),
            pinned_versions: &pinned,
            refusal: refused.as_ref(),
            installed_unresolved: some_flag(of(inputs, "installed_resolved")) == Some(false),
            target_arg: target_arg.as_deref(),
            metadata: metadata.as_ref(),
            latest_note: &note,
        },
    );
    Ok(match built {
        Ok(built) => whole(&built),
        Err(error) => failed(&error),
    })
}

/// The blocked findings of the report on `target` when its update is refused with `error`; null
/// when `error` gives none.
pub(crate) fn refused(target: &Path, error: &InstallError) -> Result<Value, WorkflowError> {
    let Some(refusal) = Refusal::of(error) else {
        return Ok(Value::None);
    };
    let inputs = ReportInputs {
        refusal: Some(&refusal),
        ..ReportInputs::default()
    };
    let facts = read_repository(target, &Interrupts::never())?;
    let report = build_report(&facts, &inputs)?;
    let blocked = report.findings.iter();
    let blocked = blocked.filter(|f| f.severity == Severity::Blocked);
    Ok(Value::List(blocked.map(finding).collect()))
}

fn failed(error: &WorkflowError) -> Value {
    dict([("exception", list(&[error.class(), error.message()]))])
}

fn command(command: &Command) -> Value {
    dict([
        ("family", str(command.family.as_str())),
        ("argv", owned_list(&command.argv)),
        ("note", str(&command.note)),
    ])
}

fn commands(all: &[Command]) -> Value {
    Value::List(all.iter().map(command).collect())
}

fn finding(finding: &Finding) -> Value {
    dict([
        ("severity", str(finding.severity.as_str())),
        ("id", str(&finding.id)),
        ("title", str(&finding.title)),
        ("detail", str(&finding.detail)),
        ("commands", commands(&finding.commands)),
    ])
}

fn findings(value: &Value) -> Checked<Vec<Finding>> {
    let given = |spec: &Value| {
        let named = |key: &str| text(of(spec, key));
        let severity = match named("severity")? {
            "blocked" => Severity::Blocked,
            "warning" => Severity::Warning,
            _ => Severity::Note,
        };
        let detail = named("detail")?;
        Ok(Finding::new(
            severity,
            named("id")?,
            named("title")?,
            detail,
        ))
    };
    items(value)?.iter().map(given).collect()
}

fn data(files: &[DataFile]) -> Value {
    let file = |file: &DataFile| {
        list_value([
            str(&file.path),
            str(file.state),
            optional(file.backup.as_deref()),
        ])
    };
    Value::List(files.iter().map(file).collect())
}

fn list_value<const N: usize>(items: [Value; N]) -> Value {
    Value::List(items.into())
}

fn whole(report: &Report) -> Value {
    let items = report.items.iter();
    let items = items.map(|i| list(&[&i.id, &i.phase, &i.governing]));
    let note = |(version, text): &(String, String)| list(&[version, text]);
    let step = |step: &RecoveryStep| {
        dict([
            ("text", str(&step.text)),
            ("commands", commands(&step.commands)),
        ])
    };
    dict([
        ("repository", str(&report.repository)),
        ("installed", optional(report.installed.as_deref())),
        ("profile", report.profile.clone()),
        ("installed_at", report.installed_at.clone()),
        ("updated_at", report.updated_at.clone()),
        ("source", optional(report.source.as_deref())),
        ("latest", optional(report.latest.as_deref())),
        ("target", optional(report.target.as_deref())),
        ("pinned", owned_list(&report.pinned)),
        ("config_default", optional(report.config_default.as_deref())),
        ("items", Value::List(items.collect())),
        (
            "active_work_item_id",
            optional(report.active_work_item_id.as_deref()),
        ),
        (
            "findings",
            Value::List(report.findings.iter().map(finding).collect()),
        ),
        (
            "new_work_only",
            Value::List(report.new_work_only.iter().map(note).collect()),
        ),
        (
            "recovery",
            Value::List(report.recovery.iter().map(step).collect()),
        ),
        (
            "inspection_complete",
            Value::Bool(report.inspection_complete),
        ),
        ("latest_note", str(&report.latest_note)),
        ("headline", str(report.headline())),
        ("exit_code", Value::int(report.doctor_exit_code().into())),
        ("has_downgrade", Value::Bool(report.has("downgrade"))),
        ("warnings", list(&report.ids(Some(Severity::Warning)))),
        ("ids", list(&report.ids(None))),
        ("text", str(&render_report(report))),
    ])
}

fn flags(pairs: &[(&str, &str)]) -> Value {
    let pair = |(a, b): &(&str, &str)| list(&[a, b]);
    Value::List(pairs.iter().map(pair).collect())
}

fn release_data(data: &ReleaseData, missing: &[&str]) -> Value {
    let signal = |s: &Signal| list(&[&s.name, &s.description]);
    dict([
        ("posture", str(&data.boundary.posture)),
        (
            "signals",
            Value::List(data.boundary.signals.iter().map(signal).collect()),
        ),
        (
            "undetectable",
            optional(data.boundary.undetectable.as_deref()),
        ),
        ("new_work_only", owned_list(&data.new_work_only)),
        ("gate_change", str(&data.gate_change)),
        ("missing", list(missing)),
    ])
}

fn tables() -> Value {
    let metadata = ReleaseMetadata::default();
    let data = BUILTIN_VERSIONS.map(|version| {
        let (data, missing) = metadata.data(version);
        (version.to_owned(), release_data(&data, &missing))
    });
    let modes = GOVERNING_VERSIONS
        .iter()
        .flat_map(|governing| [false, true].map(|human| flags(&gate_modes(governing, human))));
    dict([
        ("BUILTIN_VERSIONS", list(&BUILTIN_VERSIONS)),
        ("BUILTIN_THROUGH", str(BUILTIN_THROUGH)),
        ("data", Value::Dict(data.into())),
        ("RELEASE_COVERAGE_TITLES", list(&RELEASE_COVERAGE_TITLES)),
        ("RECORD_UNREADABLE_TITLE", str(RECORD_UNREADABLE_TITLE)),
        ("gate_modes", Value::List(modes.collect())),
    ])
}

/// What the report asks about releases, for one move.
fn releases(call: &Value) -> Checked<Value> {
    let installed = some_text(of(call, "installed"));
    let target = some_text(of(call, "target"));
    let (installed, target) = (installed.as_deref(), target.as_deref());
    let metadata = metadata(of(call, "metadata"))?.unwrap_or_default();
    let version = some_text(of(call, "version")).unwrap_or_default();
    let known = list_of(call, "known")?;
    let needs = of(call, "needs");
    let dropped = |version: &str| match of(needs, version) {
        Value::Str(why) => Some(match why.as_str() {
            "newer" => Dropped::NewerBlock,
            "malformed" => Dropped::MalformedBlock,
            "unreadable" => Dropped::Unreadable,
            minimum => Dropped::Minimum(minimum.to_owned()),
        }),
        _ => None,
    };
    let ask: &Needs<'_> = &dropped;
    let ask = matches!(needs, Value::Dict(_)).then_some(ask);

    let answer = |found: Result<Value, WorkflowError>| found.unwrap_or_else(|e| failed(&e));
    let flag = |found: Result<bool, WorkflowError>| answer(found.map(Value::Bool));
    let name = |found: Result<Option<&str>, WorkflowError>| answer(found.map(optional));
    Ok(dict([
        ("in_range", flag(in_range(&version, installed, target))),
        (
            "is_inspected",
            flag(is_inspected(&version, installed, target)),
        ),
        ("is_comparable", Value::Bool(is_comparable(&version))),
        (
            "coverage",
            answer(
                coverage_findings(installed, target, &metadata)
                    .map(|all| Value::List(all.iter().map(finding).collect())),
            ),
        ),
        (
            "new_work_only",
            answer(
                new_work_only(
                    installed.unwrap_or_default(),
                    target.unwrap_or_default(),
                    &metadata,
                )
                .map(|notes| {
                    let note = |(v, t): &(String, String)| list(&[v, t]);
                    Value::List(notes.iter().map(note).collect())
                }),
            ),
        ),
        (
            "all_versions",
            answer(metadata.all_versions().map(|all| list(&all))),
        ),
        ("newest_listed", name(metadata.newest_listed())),
        ("read_listed", list(&metadata.read_listed())),
        ("newest_read", name(metadata.newest_read())),
        ("data", {
            let (data, missing) = metadata.data(&version);
            release_data(&data, &missing)
        }),
        (
            "latest",
            answer(
                explicit_latest(&known, &metadata, ask, "page")
                    .map(|(latest, note)| list_value([optional(latest.as_deref()), str(&note)])),
            ),
        ),
    ]))
}
