//! The parity shim's operations for `release` and `installation`: they turn arguments, results
//! and errors into what `py_call.py` prints for the same Python call.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_pyvalue::value::Value;

use crate::installation::{self, Installation, InstallationError};
use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::pyops::dict_of;
use crate::release::{self, Artifact, ManagerBlock, Release, ReleaseError, VersionPart};

pub(crate) const OPS: &[(&str, Op)] = &[
    ("release.constants", |_| Ok(Outcome::Value(constants()))),
    ("release.sha256", |args| {
        Ok(string(&release::sha256(text(args, 0, "text")?.as_bytes())))
    }),
    ("release.parse_version_tuple", |args| {
        let parsed = release::parse_version_tuple(args.required(0, "text")?);
        let numbers = |parts: Vec<release::Natural>| {
            let int = |part: &release::Natural| Value::Int(part.digits().to_owned());
            Value::List(parts.iter().map(int).collect())
        };
        Ok(of_release(parsed.map(numbers)))
    }),
    ("release.manager_version_ok", |args| {
        let minimum = optional_text(args, 0, "minimum")?;
        let ok = release::manager_version_ok(minimum, optional_text(args, 1, "manager")?);
        Ok(of_release(ok.map(Value::Bool)))
    }),
    ("release.version_key", |args| {
        let key = release::version_key(text(args, 0, "name")?);
        let part = |part: &VersionPart| {
            Value::List(match part {
                VersionPart::Number(n) => {
                    vec![Value::int(0), Value::Int(n.digits().to_owned()), str("")]
                }
                VersionPart::Text(text) => vec![Value::int(1), Value::int(0), str(text)],
            })
        };
        let parts = |key: Vec<VersionPart>| Value::List(key.iter().map(part).collect());
        Ok(of_release(key.map(parts)))
    }),
    ("release.sorted_versions", |args| {
        let Value::List(names) = args.required(0, "names")? else {
            return Err(BadRequest("names must be a list".to_owned()));
        };
        let mut keyed = Vec::new();
        for name in names {
            let Value::Str(text) = name else {
                return Err(BadRequest("a name must be a string".to_owned()));
            };
            match release::version_key(text) {
                Ok(key) => keyed.push((key, name.clone())),
                Err(e) => return Ok(release_failure(e)),
            }
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        let sorted = keyed.into_iter().map(|(_, name)| name).collect();
        Ok(Outcome::Value(Value::List(sorted)))
    }),
    ("release.parse_manager_block", |args| {
        let parsed = release::parse_manager_block(args.required(0, "raw")?);
        Ok(of_release(parsed.map(|b| block(&b))))
    }),
    ("release.missing_items", |args| {
        let parsed = release::parse_manager_block(args.required(0, "raw")?);
        let missing =
            |b: ManagerBlock| Value::List(b.missing_items().into_iter().map(str).collect());
        Ok(of_release(parsed.map(missing)))
    }),
    ("release.parse_manifest_manager", |args| {
        let parsed = release::parse_manifest_manager(text(args, 0, "text")?.as_bytes());
        Ok(of_release(parsed.map(optional_block)))
    }),
    ("release.parse_manifest_manager_hex", |args| {
        let digits = text(args, 0, "digits")?;
        let byte = |i| u8::from_str_radix(digits.get(i..i + 2).unwrap_or(""), 16);
        let bytes: Result<Vec<u8>, _> = (0..digits.len()).step_by(2).map(byte).collect();
        let bytes = bytes.map_err(|e| BadRequest(format!("{digits:?}: {e}")))?;
        let parsed = release::parse_manifest_manager(&bytes);
        Ok(of_release(parsed.map(optional_block)))
    }),
    ("release.call", release_call),
    ("installation.not_managed_text", |args| {
        let target = Path::new(text(args, 0, "target")?);
        Ok(string(&installation::not_managed_text(target)))
    }),
    ("installation.installation_path", |args| {
        let path = installation::installation_path(Path::new(text(args, 0, "target")?));
        Ok(string(&path_text(&path)))
    }),
    ("installation.is_managed", |args| {
        let managed = installation::is_managed(Path::new(text(args, 0, "target")?));
        Ok(Outcome::Value(Value::Bool(managed)))
    }),
    ("installation.newer", |args| {
        let error = installation::UnsupportedInstallationSchemaError {
            message: String::new(),
            value: args.required(0, "value")?.clone(),
        };
        Ok(Outcome::Value(Value::Bool(error.newer())))
    }),
    ("installation.from_dict", |args| {
        let record = Installation::from_dict(args.required(0, "data")?);
        Ok(of_installation(record.map(|r| Outcome::Value(fields(&r)))))
    }),
    ("installation.read", |args| {
        let record = Installation::read(Path::new(text(args, 0, "target")?));
        Ok(of_installation(record.map(|r| Outcome::Value(fields(&r)))))
    }),
    ("installation.rewritten", |args| {
        let record = Installation::read(Path::new(text(args, 0, "target")?));
        let bytes = record.and_then(|r| r.serialize());
        Ok(of_installation(bytes.map(Outcome::Bytes)))
    }),
    ("installation.to_dict", |args| {
        Ok(Outcome::Value(installation(args)?.to_dict()))
    }),
    ("installation.serialize", |args| {
        let bytes = installation(args)?.serialize();
        Ok(of_installation(bytes.map(Outcome::Bytes)))
    }),
    ("installation.all_paths", |args| {
        let record = installation(args)?;
        let paths = record.all_paths().into_iter().map(str).collect();
        Ok(Outcome::Value(Value::List(paths)))
    }),
];

fn constants() -> Value {
    let list = |items: &[&str]| Value::List(items.iter().map(|item| str(item)).collect());
    let kinds = release::DETECTOR_KINDS.map(|(kind, keys)| (kind, list(keys)));
    let templates = release::RELEASE_TEMPLATES.map(|(path, category)| (path, str(category)));
    dataclass([
        ("INSTALL_PROFILES", list(&release::INSTALL_PROFILES)),
        ("STATE_TEMPLATES", list(&release::STATE_TEMPLATES)),
        ("RELEASE_TEMPLATES", dataclass(templates)),
        ("GITIGNORE_TEMPLATE", str(release::GITIGNORE_TEMPLATE)),
        ("CLAUDE_TEMPLATE", str(release::CLAUDE_TEMPLATE)),
        ("MERGED_TEMPLATES", list(&release::MERGED_TEMPLATES)),
        (
            "MANAGER_SCHEMA_VERSION",
            Value::int(release::MANAGER_SCHEMA_VERSION),
        ),
        ("DETECTOR_KINDS", dataclass(kinds)),
        ("ITEMS", list(&ManagerBlock::ITEMS)),
        ("INSTALLATION_DIR", str(installation::INSTALLATION_DIR)),
        ("INSTALLATION_FILE", str(installation::INSTALLATION_FILE)),
        ("SCHEMA_VERSION", Value::int(installation::SCHEMA_VERSION)),
    ])
}

/// `Release(root)`, then one of its methods or attributes.
fn release_call(args: &Args) -> Result<Outcome, BadRequest> {
    let root = Path::new(text(args, 0, "root")?);
    let name = text(args, 1, "name")?;
    let release = match Release::new(root) {
        Ok(release) => release,
        Err(e) => return Ok(release_failure(e)),
    };
    let full = str(release::INSTALL_PROFILE_FULL);
    let profile = args.optional(2, "argument").unwrap_or(&full);
    let location = profile;
    let artifacts = |found: Vec<Artifact>| Value::List(found.iter().map(artifact).collect());
    Ok(of_release(match name {
        "version" => Ok(release.version),
        "upstream" => Ok(release.upstream),
        "provenance" => Ok(release.provenance),
        "manifest" => Ok(release.manifest),
        "manager" => release.manager().map(optional_block),
        "artifacts" => release.artifacts().map(artifacts),
        "payload_artifacts" => release.payload_artifacts(profile).map(artifacts),
        "fixture_artifacts" => release.fixture_artifacts().map(artifacts),
        "release_template_artifacts" => release.release_template_artifacts(profile).map(artifacts),
        "installable" => release.installable(profile).map(artifacts),
        "templates" => release.templates().map(Value::List),
        "state_templates" => release.state_templates().map(Value::List),
        "verify" => release
            .verify()
            .map(|found| Value::List(found.iter().map(|p| str(p)).collect())),
        "read" | "read_verified" => {
            let bytes = if name == "read" {
                release.read(location)
            } else {
                release.read_verified(location, args.required(3, "digest")?)
            };
            return Ok(bytes.map_or_else(release_failure, Outcome::Bytes));
        }
        _ => return Err(BadRequest(format!("no such member {name:?}"))),
    }))
}

fn text<'a>(args: &'a Args, index: usize, name: &str) -> Result<&'a str, BadRequest> {
    match args.required(index, name)? {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest(format!("{name} must be a string"))),
    }
}

fn optional_text<'a>(
    args: &'a Args,
    index: usize,
    name: &str,
) -> Result<Option<&'a str>, BadRequest> {
    match args.required(index, name)? {
        Value::None => Ok(None),
        _ => text(args, index, name).map(Some),
    }
}

/// `Installation(**fields)`
fn installation(args: &Args) -> Result<Installation, BadRequest> {
    installation_of(args.required(0, "fields")?)
}

pub(crate) fn installation_of(fields: &Value) -> Result<Installation, BadRequest> {
    let Value::Dict(given) = fields else {
        return Err(BadRequest("fields must be an object".to_owned()));
    };
    let mut record = Installation::new(Value::None, Value::None, Value::None);
    for (name, value) in given {
        let map = || dict_of(value).map_err(|e| BadRequest(e.frame_text()));
        match name.as_str() {
            "workflow_version" => record.workflow_version = value.clone(),
            "profile" => record.profile = value.clone(),
            "upstream" => record.upstream = value.clone(),
            "provenance" => record.provenance = value.clone(),
            "managed" => record.managed = map()?,
            "generated" => record.generated = map()?,
            "merged" => record.merged = map()?,
            "installed_at" => record.installed_at = value.clone(),
            "updated_at" => record.updated_at = value.clone(),
            "source" => record.source = value.clone(),
            "schema_version" => record.schema_version = value.clone(),
            _ => return Err(BadRequest(format!("no such field {name:?}"))),
        }
    }
    Ok(record)
}

fn of_release(result: Result<Value, ReleaseError>) -> Outcome {
    result.map_or_else(release_failure, Outcome::Value)
}

pub(crate) fn release_failure(error: ReleaseError) -> Outcome {
    match error {
        ReleaseError::Python(e) => exception(&e),
        ReleaseError::Integrity(e) => refusal(
            "ReleaseIntegrityError",
            e.message,
            vec![
                ("kind", e.kind.map_or(Value::None, str)),
                ("version", e.version),
                ("newer_manager", Value::Bool(e.newer_manager)),
            ],
        ),
    }
}

pub(crate) fn of_installation(result: Result<Outcome, InstallationError>) -> Outcome {
    result.unwrap_or_else(|error| match error {
        InstallationError::Python(e) => exception(&e),
        InstallationError::Corrupt(m) => refusal("CorruptInstallationError", m, Vec::new()),
        InstallationError::NotInstalled(m) => refusal("NotInstalledError", m, Vec::new()),
        InstallationError::UnsupportedSchema(e) => refusal(
            "UnsupportedInstallationSchemaError",
            e.message,
            vec![("value", e.value)],
        ),
    })
}

pub(crate) fn exception(error: &WorkflowError) -> Outcome {
    Outcome::Exception {
        class: error.class().to_owned(),
        message: error.message().to_owned(),
    }
}

pub(crate) fn refusal(class: &str, message: String, fields: Vec<(&str, Value)>) -> Outcome {
    let owned = |(name, value): (&str, Value)| (name.to_owned(), value);
    Outcome::Refusal {
        class: class.to_owned(),
        message,
        fields: fields.into_iter().map(owned).collect(),
    }
}

fn str(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn string(text: &str) -> Outcome {
    Outcome::Value(str(text))
}

fn optional(text: &Option<String>) -> Value {
    text.as_deref().map_or(Value::None, str)
}

fn strings(items: &[String]) -> Value {
    Value::List(items.iter().map(|item| str(item)).collect())
}

/// A dataclass, or a dict: its fields in order.
fn dataclass<const N: usize>(fields: [(&str, Value); N]) -> Value {
    let owned = fields.map(|(name, value)| (name.to_owned(), value));
    Value::Dict(owned.into())
}

fn artifact(a: &Artifact) -> Value {
    dataclass([
        ("target_path", a.target_path.clone()),
        ("location", a.location.clone()),
        ("sha256", a.sha256.clone()),
        ("size", a.size.clone()),
        ("executable", a.executable.clone()),
        ("category", a.category.clone()),
    ])
}

pub(crate) fn fields(r: &Installation) -> Value {
    dataclass([
        ("workflow_version", r.workflow_version.clone()),
        ("profile", r.profile.clone()),
        ("upstream", r.upstream.clone()),
        ("provenance", r.provenance.clone()),
        ("managed", Value::Dict(r.managed.clone())),
        ("generated", Value::Dict(r.generated.clone())),
        ("merged", Value::Dict(r.merged.clone())),
        ("installed_at", r.installed_at.clone()),
        ("updated_at", r.updated_at.clone()),
        ("source", r.source.clone()),
        ("schema_version", r.schema_version.clone()),
    ])
}

fn optional_block(parsed: Option<ManagerBlock>) -> Value {
    parsed.map_or(Value::None, |b| block(&b))
}

pub(crate) fn block(b: &ManagerBlock) -> Value {
    let signal = |s: &release::SignalSpec| {
        let detect = dataclass([
            ("kind", str(s.detect.kind)),
            ("key", optional(&s.detect.key)),
            ("value", s.detect.value.clone()),
            ("phases", strings(&s.detect.phases)),
        ]);
        dataclass([
            ("name", str(&s.name)),
            ("label", str(&s.label)),
            ("detect", detect),
        ])
    };
    let boundary = |b: &release::BoundarySpec| {
        dataclass([
            ("posture", str(&b.posture)),
            ("undetectable", optional(&b.undetectable)),
            (
                "signals",
                Value::List(b.signals.iter().map(signal).collect()),
            ),
        ])
    };
    let exception = |e: &release::PortabilityException| {
        dataclass([
            ("suite", str(&e.suite)),
            ("test", str(&e.test)),
            ("reason", str(&e.reason)),
            ("requires", optional(&e.requires)),
            ("defect", optional(&e.defect)),
        ])
    };
    let conformance = |c: &release::Conformance| {
        let exceptions = c.portability_exceptions.iter().map(exception).collect();
        dataclass([
            ("suites", Value::Dict(c.suites.clone())),
            ("portability_exceptions", Value::List(exceptions)),
        ])
    };
    let or_none = |value: Option<Value>| value.unwrap_or(Value::None);
    dataclass([
        ("min_manager_version", optional(&b.min_manager_version)),
        (
            "downgrade_boundary",
            or_none(b.downgrade_boundary.as_ref().map(boundary)),
        ),
        (
            "new_work_only",
            or_none(b.new_work_only.as_deref().map(strings)),
        ),
        ("gate_default_change", optional(&b.gate_default_change)),
        (
            "conformance",
            or_none(b.conformance.as_ref().map(conformance)),
        ),
    ])
}
