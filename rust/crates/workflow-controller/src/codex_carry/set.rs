//! Which paths a role carries, and the dirty paths of the managed repository.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{py_join, read_bytes};
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_str};
use workflow_platform::process::Interrupts;
use workflow_pyast::ast::{Ast, Const, Kind, NodeId, F};

use super::{
    document, head, refused, refused_with, string, strings, CarryStop, Cause, Result, Steps,
    STATE_PATH,
};
use crate::gitrepo::{self, Runner};
use crate::protocol;
use crate::review_recorder::Stage;
use crate::usage::index;
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// The roles, and the stage at which the Workflow command of each works.
pub const ROLES: [(&str, Stage); 3] = [
    ("apply-plan-review", Stage::Plan),
    ("apply-implementation-review", Stage::Implementation),
    ("milestone-implement-self-review", Stage::Implementation),
];

pub const ITEM_ROOT: &str = ".ai-review";
/// The folders of `.ai-review/<work item>/` that a worker reads.
pub const IN_DIRS: [&str; 3] = ["feedback", "plan-inputs", "current"];

/// The files under `.ai-review/<work item>/` that the author writes for the next generation; these come
/// back.
fn out_members(stage: Stage) -> &'static [&'static str] {
    match stage {
        Stage::Plan => &[
            "plan-inputs/REVIEW_REQUEST.md",
            "plan-inputs/TEST_RESULTS.md",
            "plan-inputs/CONTEXT_FILES.txt",
        ],
        Stage::Implementation => &[
            "current/REVIEW_REQUEST.md",
            "current/IMPLEMENTATION_SUMMARY.md",
            "current/TEST_RESULTS.md",
            "current/CONTEXT_FILES.txt",
            "current/PLAN.md",
        ],
    }
}

/// What the Workflow's generators write under `.ai-review/<work item>/`. It never comes back and is never
/// judged.
pub const ITEM_ROOT_DERIVED: [&str; 7] = [
    ".pin",
    "AMENDMENT_DIFF.patch",
    "CHANGES_SINCE_REVIEW.md",
    "review-bundle.tar.gz",
    "review-bundle.tar.gz.tmp",
    "REJECTED",
    "review-baselines",
];
pub const ITEM_ROOT_DERIVED_PREFIXES: [&str; 6] = [
    "current.staging-",
    ".pin.staging-",
    "current.old-",
    ".pin.old-",
    "current.rejected-",
    ".pin.",
];
/// The generated part of an implementation's `current/`. That of a plan is generated as a whole.
const CURRENT_DERIVED: [&str; 5] = [
    "MANIFEST.md",
    "CHANGED_FILES.txt",
    "DIFF.patch",
    "COMMITS.txt",
    "files",
];

const FINGERPRINT_KEY: &str = "scripts/workflow_fingerprint.py";
const STAGING_PREFIXES: &str = "_LEFTOVER_STAGING_PREFIXES";
const CHANGES_FILE: &str = "CHANGES_SINCE_REVIEW_FILE";
const BASELINE_FOLDER: &str = "STAGE_BASELINE_DIR";

/// The scripts of an installation: each key with its bytes.
pub type Sources = Vec<(String, Vec<u8>)>;

/// The names of generated files that the Workflow's own script gives.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkflowNames {
    pub staging_prefixes: Vec<String>,
    pub changes_file: Option<String>,
    pub baseline_folder: Option<String>,
}

/// A literal that stands for a name.
enum Literal {
    Text(String),
    Texts(Vec<String>),
    /// A literal that names nothing.
    Other,
}

/// Reads the names from the source of the Workflow's script, which is parsed and never run. There are none
/// without a source and in one that does not parse.
pub fn workflow_names(sources: Option<&Sources>) -> WorkflowNames {
    let mut names = WorkflowNames::default();
    let source = sources.and_then(|sources| {
        let source = sources.iter().find(|(key, _)| key == FINGERPRINT_KEY);
        source.and_then(|(_, data)| decode_utf8_strict(data).ok())
    });
    let Some(source) = source else {
        return names;
    };
    let options = workflow_pyast::Options::default();
    let Ok(parsed) = workflow_pyast::parse(&source, "<unknown>", options) else {
        return names;
    };
    let ast = &parsed.ast;
    for statement in nodes(ast.field(parsed.root, "body")) {
        let targets = match ast.node(statement).kind {
            Kind::AnnAssign => nodes(ast.field(statement, "target")),
            Kind::Assign => nodes(ast.field(statement, "targets")),
            _ => continue,
        };
        let value = nodes(ast.field(statement, "value"));
        let Some(value) = value.first() else {
            continue;
        };
        for target in targets {
            let Some(F::Ident(name)) = ast.field(target, "id") else {
                continue;
            };
            let Some(value) = literal(ast, *value) else {
                continue;
            };
            let text = match &value {
                Literal::Text(text) => Some(text.clone()),
                _ => None,
            };
            match &**name {
                STAGING_PREFIXES => {
                    names.staging_prefixes = match value {
                        // As Python iterates over a text.
                        Literal::Text(text) => text.chars().map(String::from).collect(),
                        Literal::Texts(texts) => texts,
                        Literal::Other => Vec::new(),
                    }
                }
                CHANGES_FILE => names.changes_file = text,
                BASELINE_FOLDER => names.baseline_folder = text,
                _ => {}
            }
        }
    }
    names
}

/// The nodes in a field.
fn nodes(field: Option<&F>) -> Vec<NodeId> {
    match field {
        Some(F::Node(node)) => vec![*node],
        Some(F::Seq(items)) => items.iter().flat_map(|item| nodes(Some(item))).collect(),
        _ => Vec::new(),
    }
}

/// `ast.literal_eval` as far as a name needs it; `None` for what is no literal.
fn literal(ast: &Ast, node: NodeId) -> Option<Literal> {
    match ast.node(node).kind {
        Kind::Constant => Some(match ast.field(node, "value") {
            Some(F::Const(Const::Str(text))) => String::from_utf8(text.to_utf8_surrogatepass())
                .map_or(Literal::Other, Literal::Text),
            _ => Literal::Other,
        }),
        Kind::Tuple | Kind::List | Kind::Set => {
            let items = nodes(ast.field(node, "elts")).into_iter();
            let items: Option<Vec<Literal>> = items.map(|item| literal(ast, item)).collect();
            let texts = items?.into_iter().map(|item| match item {
                Literal::Text(text) => Some(text),
                _ => None,
            });
            Some(
                texts
                    .collect::<Option<_>>()
                    .map_or(Literal::Other, Literal::Texts),
            )
        }
        _ => None,
    }
}

/// The scripts of the managed repository's Workflow, for [`compute`]; `None` when the installation cannot
/// be read. That the record names another content of the native executable does not matter here.
pub fn verified_sources(root: &Path) -> Result<Option<Sources>> {
    let read = || {
        let managed = protocol::read_managed(root)?;
        protocol::script_set(root, &managed, false)
    };
    match read() {
        Ok(set) => Ok(Some(set.sources)),
        Err(QueryError::Refused(_)) => Ok(None),
        Err(QueryError::Raised(error)) => Err(error.into()),
        Err(QueryError::Interrupted) => Err(CarryStop::Interrupted),
    }
}

/// The paths that one role carries for one work item. All are relative to the repository, except the
/// derived ones, which are relative to `item_root`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CarrySet {
    pub role: String,
    pub stage: Stage,
    pub work_item_id: String,
    /// The files of the plan role that go in and come back, the state file among them.
    pub named: Vec<String>,
    /// `.ai-review/<work item>`
    pub item_root: String,
    /// What comes back from there.
    pub out_members: Vec<String>,
    pub derived_names: Vec<String>,
    pub derived_prefixes: Vec<String>,
}

impl CarrySet {
    /// Every path that is judged and that comes back when it changed.
    pub fn members(&self) -> impl Iterator<Item = &str> {
        let members = self.named.iter().chain(&self.out_members);
        members.map(String::as_str)
    }

    pub(super) fn is_named(&self, path: &str) -> bool {
        self.named.iter().any(|named| named == path)
    }

    pub(super) fn is_out_member(&self, path: &str) -> bool {
        self.out_members.iter().any(|member| member == path)
    }

    /// Whether a path under the item root is generated.
    pub fn is_derived(&self, rel: &str) -> bool {
        let mut parts = rel.split('/');
        let first = parts.next().unwrap_or_default();
        let starts = |prefix: &String| first.starts_with(prefix.as_str());
        if self.derived_names.iter().any(|name| name == first)
            || self.derived_prefixes.iter().any(starts)
        {
            return true;
        }
        first == "current"
            && match self.stage {
                Stage::Plan => true,
                Stage::Implementation => parts
                    .next()
                    .is_some_and(|part| CURRENT_DERIVED.contains(&part)),
            }
    }

    /// The `set` of the recorded block.
    pub(super) fn to_value(&self) -> Value {
        Value::Dict(crate::runtime::evidence(vec![
            ("role", string(self.role.as_str())),
            ("work_item_id", string(self.work_item_id.as_str())),
            ("named", strings(&self.named)),
            ("item_root", string(self.item_root.as_str())),
            ("out_members", strings(&self.out_members)),
        ]))
    }
}

fn unique(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut found = Vec::new();
    for name in names {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// The set of a role. The plan role's files are the ones that the entry of the work item in the managed
/// state file names. A name that the Workflow's script in `sources` has besides the built-in ones is
/// derived too.
pub fn compute(
    root: &Path,
    work_item_id: &str,
    role: &str,
    sources: Option<&Sources>,
) -> Result<CarrySet> {
    let Some((_, stage)) = ROLES.into_iter().find(|(name, _)| *name == role) else {
        let roles = ROLES.map(|(name, _)| py_repr_str(name)).join(", ");
        let message = format!("role must be one of ({roles}), not {}", py_repr_str(role));
        return Err(WorkflowError::builtin("ValueError", message).into());
    };
    let item_root = format!("{ITEM_ROOT}/{work_item_id}");
    let named = match stage {
        Stage::Plan => named_files(root, work_item_id).map_err(|error| {
            let message = format!(
                "the state file does not give {}'s carry paths: {}",
                py_repr_str(work_item_id),
                error.message()
            );
            let evidence = vec![("work_item_id", string(work_item_id))];
            refused(Cause::ManagedChanged, message, evidence)
        })?,
        Stage::Implementation => Vec::new(),
    };
    let names = workflow_names(sources);
    let extra = names.changes_file.into_iter().chain(names.baseline_folder);
    Ok(CarrySet {
        role: role.to_owned(),
        stage,
        work_item_id: work_item_id.to_owned(),
        named,
        out_members: out_members(stage)
            .iter()
            .map(|member| format!("{item_root}/{member}"))
            .collect(),
        item_root,
        derived_names: unique(
            ITEM_ROOT_DERIVED
                .map(str::to_owned)
                .into_iter()
                .chain(extra),
        ),
        derived_prefixes: unique(
            ITEM_ROOT_DERIVED_PREFIXES
                .map(str::to_owned)
                .into_iter()
                .chain(names.staging_prefixes),
        ),
    })
}

/// The files that the state file names for a work item, then the state file.
fn named_files(root: &Path, work_item_id: &str) -> Result<Vec<String>, WorkflowError> {
    let path = py_join(root, Path::new(STATE_PATH));
    let data = read_bytes(&path).map_err(|error| error.exception(&path))?;
    let state = document(&data)?;
    let item = index(index(&state, "work_items")?, work_item_id)?;
    let registry = index(item, "registry_path")?;
    let plan = index(item, "plan_path")?;
    let mapping = index(item, "mapping_path")?;
    let type_error = |message: String| WorkflowError::builtin("TypeError", message);
    if !matches!(registry, Value::Str(_) | Value::List(_) | Value::Dict(_)) {
        let kind = registry.type_name();
        let message = format!("argument of type '{kind}' is not a container or iterable");
        return Err(type_error(message));
    }
    let mut named = Vec::new();
    for (key, value) in [
        ("plan_path", plan),
        ("registry_path", registry),
        ("mapping_path", mapping),
    ] {
        let Value::Str(path) = value else {
            let kind = value.type_name();
            return Err(type_error(format!(
                "{key} is not a text but of type '{kind}'"
            )));
        };
        named.push(path.clone());
    }
    let folder = named[1].rsplit_once('/');
    let artifacts = format!("{work_item_id}-artifacts.json");
    named.push(folder.map_or(artifacts.clone(), |(folder, _)| {
        format!("{folder}/{artifacts}")
    }));
    named.push(STATE_PATH.to_owned());
    Ok(unique(named))
}

/// The uncommitted paths of the managed repository, sorted: tracked changes, intent-to-add paths and
/// untracked files that are not ignored.
pub fn dirty_paths(
    root: &Path,
    runner: Option<&Runner>,
    interrupts: &Interrupts,
) -> Result<Vec<String>> {
    let steps = Steps(interrupts);
    let read = || {
        let mut paths = steps.run(|| gitrepo::tracked_change_paths(root, runner, true))?;
        paths.extend(steps.run(|| gitrepo::untracked_files(root, runner, true))?);
        Ok(paths)
    };
    let mut paths = read().map_err(|stop: CarryStop| {
        stop.or_refused(|error| {
            let message = format!(
                "the managed repository could not be read: {}",
                error.message
            );
            refused_with(Cause::ForeignDirt, message, error.evidence)
        })
    })?;
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

/// Refuses a managed repository with an uncommitted path that the set does not name. Gives the named ones
/// that are dirty.
pub fn check_dirty(
    root: &Path,
    set: &CarrySet,
    runner: Option<&Runner>,
    interrupts: &Interrupts,
) -> Result<Vec<String>> {
    let dirty = dirty_paths(root, runner, interrupts)?;
    let foreign = dirty.iter().filter(|path| !set.is_named(path));
    let foreign: Vec<String> = foreign.cloned().collect();
    if foreign.is_empty() {
        return Ok(dirty);
    }
    let first = head(&foreign);
    let message = format!(
        "the managed repository has uncommitted paths outside the carry set: {}",
        first.join(", ")
    );
    let evidence = vec![
        ("paths", strings(&first)),
        ("count", Value::int(foreign.len() as i64)),
    ];
    Err(refused(Cause::ForeignDirt, message, evidence))
}
