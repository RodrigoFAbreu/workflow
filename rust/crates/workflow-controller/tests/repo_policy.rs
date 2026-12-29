//! The tests of the Controller's `tests/test_repo_policy.py`, with the same names. The parity
//! cases `c7-policy-*` compare the exact refusals and Git calls.

mod program;

use std::fs;
use std::ops::Deref;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use workflow_controller::conventional_commit;
use workflow_controller::errors::ErrorKind;
use workflow_controller::forge::FORGES;
use workflow_controller::repo_policy::{
    milestone_branches_enabled, parse_policy, read_committed_policy, read_committed_policy_bytes,
    read_committed_version, release_enabled, MilestoneBranches, PolicyError, Release,
    RepositoryPolicy, FORGE_KINDS, POLICY_PATH,
};
use workflow_controller::value::{dumps_with, loads, DumpOptions, Value};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::temp::{SystemTempRoot, TempRoot};

use program::write_program;

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PULL_REQUEST: &str = "milestone_branches.pull_request";
const NOTES: &str = "milestone_branches.pull_request.release_notes";

/// `fixtures.LEGACY_POLICY`, which the Python tests compare with the plan that defines it.
const LEGACY: &str = r#"{
  "schema_version": 1,
  "trunk": {"branch": "main", "remote": "origin"},
  "forge": {"kind": "github", "repository": "RodrigoFAbreu/workflow-controller"},
  "milestone_branches": {
    "enabled": true,
    "branch_format": "milestone/{work_item_id}",
    "pull_request": {"draft": true, "ready_requires_green_checks": true}
  },
  "release": {
    "enabled": true,
    "trigger": "version_change",
    "version_source": {"kind": "pyproject", "path": "pyproject.toml"},
    "version_scheme": "semver",
    "tag_format": "v{version}",
    "abandoned_tags": ["v1.1.0"],
    "build": {"kind": "command",
              "argv": ["python", "-m", "pip", "wheel", "--no-deps", "-w", "dist", "."],
              "env": {"WORKFLOW_CONTROLLER_RELEASE_TAG": "{tag}"}},
    "verify": {"kind": "command",
               "argv": ["python3", "tools/release.py", "verify-wheel", "{artifact}",
                        "--tag", "{tag}", "--commit", "{commit}"]},
    "artifacts": {"paths": ["dist/workflow_controller-{version}-py3-none-any.whl"],
                  "checksums": "SHA256SUMS"},
    "publication": {"kind": "github_release", "title": "{tag}",
                    "notes": "workflow-controller {tag}"}
  }
}
"#;

fn replaced(text: &str, old: &str, new: &str) -> String {
    assert!(text.contains(old), "{old}");
    text.replacen(old, new, 1)
}

/// `fixtures.CONVENTIONAL_POLICY`.
fn conventional_text() -> String {
    let text = replaced(
        LEGACY,
        r#""ready_requires_green_checks": true}"#,
        r#""ready_requires_green_checks": true, "merge_method": "squash"}"#,
    );
    let text = replaced(&text, "version_change", "conventional_commit");
    replaced(
        &text,
        r#""version_source": {"kind": "pyproject", "path": "pyproject.toml"},"#,
        r#""change_types": {"feat": "minor", "fix": "patch", "perf": "patch", "refactor": "patch",
                     "revert": "patch", "build": "patch", "style": "patch",
                     "docs": "none", "chore": "none", "ci": "none", "test": "none"},"#,
    )
}

/// The policy that the Controller's own repository commits.
fn reference_text() -> String {
    replaced(
        &conventional_text(),
        r#""merge_method": "squash"}"#,
        r#""merge_method": "squash",
                     "auto_merge": true, "release_workflow": "ci.yml"}"#,
    )
}

/// A policy document that a test edits. Values are given as JSON.
#[derive(Clone)]
struct Document(Value);

impl Document {
    fn legacy() -> Self {
        Document(loads(LEGACY).unwrap())
    }

    fn conventional() -> Self {
        Document(loads(&conventional_text()).unwrap())
    }

    /// The members of the object at a dotted path; the empty path is the document.
    fn object(&mut self, path: &str) -> &mut Vec<(String, Value)> {
        let mut place = &mut self.0;
        for key in path.split('.').filter(|key| !key.is_empty()) {
            let Value::Dict(items) = place else {
                panic!("{path}")
            };
            place = &mut items.iter_mut().find(|(name, _)| name == key).unwrap().1;
        }
        match place {
            Value::Dict(items) => items,
            other => panic!("{path} is {other:?}"),
        }
    }

    fn split(path: &str) -> (&str, &str) {
        path.rsplit_once('.').unwrap_or(("", path))
    }

    fn set(mut self, path: &str, json: &str) -> Self {
        let (parent, key) = Self::split(path);
        let value = loads(json).unwrap_or_else(|error| panic!("{json}: {error}"));
        let items = self.object(parent);
        match items.iter_mut().find(|(name, _)| name == key) {
            Some(item) => item.1 = value,
            None => items.push((key.to_owned(), value)),
        }
        self
    }

    fn remove(mut self, path: &str) -> Self {
        let (parent, key) = Self::split(path);
        let items = self.object(parent);
        let before = items.len();
        items.retain(|(name, _)| name != key);
        assert_eq!(items.len() + 1, before, "{path}");
        self
    }

    fn append(mut self, path: &str, json: &str) -> Self {
        let (parent, key) = Self::split(path);
        let items = self.object(parent);
        let item = items.iter_mut().find(|(name, _)| name == key).unwrap();
        let Value::List(list) = &mut item.1 else {
            panic!("{path}")
        };
        list.push(loads(json).unwrap());
        self
    }

    fn encode(&self) -> String {
        dumps_with(&self.0, &DumpOptions::INDENT2).unwrap()
    }

    #[track_caller]
    fn parse(&self) -> RepositoryPolicy {
        parsed(&self.encode())
    }

    #[track_caller]
    fn branches(&self) -> MilestoneBranches {
        self.parse().milestone_branches
    }

    /// The refusal names `field`, and its message holds each part in this order.
    #[track_caller]
    fn refuses(&self, field: &str, parts: &[&str]) {
        refuses(self.encode().as_bytes(), Some(field), parts);
    }
}

#[track_caller]
fn parsed(text: &str) -> RepositoryPolicy {
    parse_policy(text.as_bytes()).unwrap()
}

/// A JSON string.
fn quoted(text: &str) -> String {
    dumps_with(&Value::Str(text.to_owned()), &DumpOptions::DEFAULT).unwrap()
}

/// The message and the evidence of a refusal of this module.
#[track_caller]
fn refusal<T>(result: Result<T, PolicyError>) -> (String, Value) {
    match result {
        Err(PolicyError::Refused(error)) => {
            assert_eq!(error.kind, ErrorKind::InvalidRepositoryPolicyError);
            assert!(error.kind.is_a(ErrorKind::ControllerError));
            assert_eq!(error.kind.code(), "INVALID_REPOSITORY_POLICY");
            (error.message, Value::Dict(error.evidence))
        }
        Err(other) => panic!("not a refusal: {other}"),
        Ok(_) => panic!("accepted"),
    }
}

#[track_caller]
fn holds(message: &str, parts: &[&str]) {
    let mut rest = message;
    for part in parts {
        let Some(at) = rest.find(part) else {
            panic!("{part:?} is not in {message:?}");
        };
        rest = &rest[at + part.len()..];
    }
}

#[track_caller]
fn refuses(raw: &[u8], field: Option<&str>, parts: &[&str]) {
    let (message, evidence) = refusal(parse_policy(raw));
    let field = field.map_or(Value::None, |field| Value::Str(field.to_owned()));
    assert_eq!(evidence.get("field"), Some(&field), "{message}");
    holds(&message, parts);
}

/// The text of a `ValueError`.
#[track_caller]
fn value_error<T: std::fmt::Debug>(
    result: Result<T, workflow_core::errors::WorkflowError>,
    part: &str,
) {
    let error = result.unwrap_err();
    assert_eq!(error.class(), "ValueError");
    holds(error.message(), &[part]);
}

// --------------------------------------------------------------- ReferencePolicyTest

#[test]
fn test_the_reference_file_validates() {
    let raw = reference_text();
    let policy = parsed(&raw);
    assert_eq!(policy.trunk_branch, "main");
    assert_eq!(policy.trunk_remote, "origin");
    assert_eq!(policy.forge_repository, "RodrigoFAbreu/workflow-controller");
    assert!(milestone_branches_enabled(Some(&policy)));
    assert!(release_enabled(Some(&policy)));
    let branch = policy.milestone_branches.branch_name("some-item");
    assert_eq!(branch.unwrap(), "milestone/some-item");
    let release = &policy.release;
    assert_eq!(release.tag_for("1.2.3").unwrap(), "v1.2.3");
    assert_eq!(release.version_of_tag("v1.1.0").unwrap(), "1.1.0");
    assert_eq!(release.abandoned_tags, ["v1.1.0"]);
    assert_eq!(policy.sha256, sha256_hex(raw.as_bytes()));
    let commit = "c".repeat(40);
    let values = [
        ("artifact", "dist/w.whl"),
        ("tag", "v1.2.3"),
        ("commit", commit.as_str()),
        ("version", "1.2.3"),
    ];
    let (argv, env) = release.verify.render(&values).unwrap();
    assert_eq!(
        argv,
        [
            "python3",
            "tools/release.py",
            "verify-wheel",
            "dist/w.whl",
            "--tag",
            "v1.2.3",
            "--commit",
            &commit
        ]
    );
    assert!(env.is_empty());
    let values = [("tag", "v1.2.3"), ("version", "1.2.3"), ("commit", "c")];
    let (_, env) = release.build.render(&values).unwrap();
    let expected = ("WORKFLOW_CONTROLLER_RELEASE_TAG", "v1.2.3");
    assert_eq!(env, [(expected.0.to_owned(), expected.1.to_owned())]);
}

#[test]
fn test_the_post_cutover_block_validates() {
    let policy = parsed(&conventional_text());
    assert_eq!(policy.release.trigger, "conventional_commit");
    assert_eq!(policy.milestone_branches.merge_method, "squash");
    let feat = ("feat".to_owned(), "minor".to_owned());
    assert!(policy.release.change_types.contains(&feat));
    assert!(policy.release.bump_overrides.is_empty());
    assert_eq!(policy.release.version_source_kind, None);
    assert_eq!(policy.release.version_source_path, None);
    // Everything but the trigger and the merge method is the older policy's.
    let legacy = parsed(LEGACY);
    assert_eq!(policy.trunk_branch, legacy.trunk_branch);
    assert_eq!(policy.trunk_remote, legacy.trunk_remote);
    assert_eq!(policy.forge_kind, legacy.forge_kind);
    assert_eq!(policy.forge_repository, legacy.forge_repository);
    let same = Release {
        trigger: legacy.release.trigger.clone(),
        version_source_kind: legacy.release.version_source_kind.clone(),
        version_source_path: legacy.release.version_source_path.clone(),
        change_types: Vec::new(),
        ..policy.release
    };
    assert_eq!(same, legacy.release);
}

#[test]
fn test_the_reference_version_source_reads_this_repositorys_pyproject() {
    // The reference releases by commits, so it has no version source to read.
    let release = parsed(&reference_text()).release;
    let text = "[project]\nname = \"x\"\ndynamic = [\"version\"]\n";
    value_error(release.read_version(text), "conventional_commit");
}

// --------------------------------------------------------------- ValidationRefusalTest

#[test]
fn test_not_utf8_json_or_an_object() {
    refuses(b"\xff\xfe", None, &["not UTF-8"]);
    refuses(b"{", None, &["not valid JSON"]);
    refuses(b"[]", Some("(top level)"), &["must be a JSON object"]);
}

/// Python reads these documents and this port does not, so it must refuse them.
#[test]
fn a_document_that_the_port_cannot_read_is_refused() {
    let surrogate = replaced(LEGACY, "\"main\"", r#""\ud800""#);
    refuses(surrogate.as_bytes(), None, &["is not valid JSON"]);
    let deep = format!("{}{}", "[".repeat(1100), "]".repeat(1100));
    refuses(deep.as_bytes(), None, &["is not valid JSON"]);
}

#[test]
fn test_duplicate_key() {
    let raw = replaced(
        LEGACY,
        r#""schema_version": 1,"#,
        r#""schema_version": 1, "schema_version": 1,"#,
    );
    refuses(raw.as_bytes(), None, &["duplicate key 'schema_version'"]);
}

#[test]
fn test_unknown_key_at_every_level() {
    for (path, value, field) in [
        ("extra", "1", "(top level)"),
        ("trunk.protected", "true", "trunk"),
        ("forge.host", "\"x\"", "forge"),
        (
            "milestone_branches.merge_method",
            "\"merge\"",
            "milestone_branches",
        ),
        (
            "milestone_branches.pull_request.x",
            "1",
            "milestone_branches.pull_request",
        ),
        ("release.channel", "\"beta\"", "release"),
        ("release.version_source.x", "1", "release.version_source"),
        ("release.build.shell", "true", "release.build"),
        ("release.verify.cwd", "\".\"", "release.verify"),
        ("release.artifacts.x", "1", "release.artifacts"),
        ("release.publication.draft", "true", "release.publication"),
    ] {
        let document = Document::legacy().set(path, value);
        document.refuses(field, &["unknown key"]);
    }
}

#[test]
fn test_missing_required_key() {
    let missing = &["missing required"];
    let document = Document::legacy().remove("release.tag_format");
    document.refuses("release", missing);
    Document::legacy()
        .remove("trunk")
        .refuses("(top level)", missing);
}

#[test]
fn test_schema_version() {
    for value in ["2", "0", "\"1\"", "true", "1.0"] {
        let document = Document::legacy().set("schema_version", value);
        document.refuses("schema_version", &["unsupported schema_version"]);
    }
}

#[test]
fn test_unknown_placeholder() {
    let document = Document::legacy().append("release.verify.argv", "\"{branch}\"");
    document.refuses("release.verify.argv[8]", &["unknown placeholder {branch}"]);
}

#[test]
fn test_placeholder_outside_its_fields_set() {
    let document = Document::legacy().append("release.build.argv", "\"{artifact}\"");
    document.refuses("release.build.argv[8]", &["does not admit"]);
    let document = Document::legacy().append("release.artifacts.paths", "\"dist/{tag}.whl\"");
    document.refuses("release.artifacts.paths[1]", &["does not admit"]);
}

#[test]
fn test_unmatched_brace() {
    let document = Document::legacy().set("release.publication.title", "\"{tag\"");
    document.refuses("release.publication.title", &["unmatched brace"]);
}

fn with_format(trunk: &str, format: &str) -> Document {
    Document::legacy()
        .set("trunk.branch", &quoted(trunk))
        .set("milestone_branches.branch_format", &quoted(format))
}

#[test]
fn test_branch_format_needs_the_id_exactly_once() {
    for format in ["milestone/fixed", "m/{work_item_id}/{work_item_id}"] {
        with_format("main", format).refuses("milestone_branches.branch_format", &["exactly once"]);
    }
}

#[test]
fn test_branch_format_must_render_a_valid_ref_over_the_id_alphabet() {
    for format in [
        "milestone/.{work_item_id}",
        "milestone..{work_item_id}",
        "-{work_item_id}",
        "m/{work_item_id}.",
        "m//{work_item_id}",
        "m/{work_item_id} x",
        // Not valid only for the ids that complete ".lock".
        "m/x.{work_item_id}",
        "m/x.lo{work_item_id}",
        "m/x.loc{work_item_id}",
    ] {
        with_format("main", format).refuses(
            "milestone_branches.branch_format",
            &["not a valid branch name"],
        );
    }
}

#[test]
fn test_branch_format_must_not_render_the_trunk() {
    for (trunk, format) in [
        ("main", "{work_item_id}"),
        ("main", "ma{work_item_id}"),
        ("main", "main/{work_item_id}"),
        ("release/main", "{work_item_id}"),
        ("release/main", "{work_item_id}/main"),
        ("main", "mai{work_item_id}/x"),
    ] {
        with_format(trunk, format).refuses("milestone_branches.branch_format", &["trunk"]);
    }
}

#[test]
fn test_admissible_branch_formats() {
    for (trunk, format) in [
        ("main", "feature/{work_item_id}-wip"),
        ("main", "mainline/{work_item_id}"),
        ("Trunk", "{work_item_id}"),
        ("main", "Main/{work_item_id}"),
    ] {
        let branches = with_format(trunk, format).branches();
        assert_eq!(branches.branch_format, format);
    }
}

#[test]
fn test_trunk_must_be_a_valid_branch() {
    let document = Document::legacy().set("trunk.branch", "\"a..b\"");
    document.refuses("trunk.branch", &["not a valid branch name"]);
    // Git would take it for the branch that was checked out before.
    let document = Document::legacy().set("trunk.branch", "\"@{-1}\"");
    document.refuses("trunk.branch", &["not a valid branch name"]);
    let document = Document::legacy().set("trunk.remote", "\"-o\"");
    document.refuses("trunk.remote", &["not a remote name"]);
}

#[test]
fn test_tag_format_must_be_invertible() {
    for format in [
        "release",
        "v{version}-{version}",
        "v{version}-{commit}",
        "{tag}",
    ] {
        let document = Document::legacy().set("release.tag_format", &quoted(format));
        document.refuses("release.tag_format", &["not invertible"]);
    }
}

#[test]
fn test_tag_format_must_render_a_valid_tag() {
    for format in [
        "v {version}",
        "v{version}.lock",
        "v{version}/",
        "v{version}~",
        "-v{version}",
        "--{version}",
    ] {
        let document = Document::legacy().set("release.tag_format", &quoted(format));
        document.refuses("release.tag_format", &["not a valid tag name"]);
    }
}

#[test]
fn test_another_invertible_tag_format() {
    let document = Document::legacy()
        .set("release.tag_format", "\"release-{version}-final\"")
        .set("release.abandoned_tags", r#"["release-1.1.0-final"]"#);
    let release = document.parse().release;
    let version = release.version_of_tag("release-2.0.1-final");
    assert_eq!(version.as_deref(), Some("2.0.1"));
    for tag in [
        "release-2.0.1",
        "v2.0.1",
        "release--final",
        "release-2.0-final",
    ] {
        assert_eq!(release.version_of_tag(tag), None, "{tag}");
    }
}

#[test]
fn test_abandoned_tag_must_render_from_the_tag_format() {
    for tag in ["1.1.0", "v1.1", "vx.y.z", "v01.1.0", ""] {
        let tags = format!("[{}]", quoted(tag));
        let part = if tag.is_empty() {
            "non-empty string"
        } else {
            "does not render"
        };
        let document = Document::legacy().set("release.abandoned_tags", &tags);
        document.refuses("release.abandoned_tags[0]", &[part]);
    }
    let document = Document::legacy().set("release.abandoned_tags", r#"["v1.1.0", "v1.1.0"]"#);
    document.refuses("release.abandoned_tags", &["more than once"]);
}

#[test]
fn test_abandoned_tags_are_optional() {
    let document = Document::legacy().remove("release.abandoned_tags");
    assert!(document.parse().release.abandoned_tags.is_empty());
}

#[test]
fn test_unknown_adapter_kind_names_the_known_ones() {
    for (field, value, known) in [
        (
            "release.version_source.kind",
            "gradle-properties",
            "['pyproject']",
        ),
        ("release.version_scheme", "calver", "['semver']"),
        ("release.build.kind", "shell", "['command']"),
        ("release.verify.kind", "script", "['command']"),
        (
            "release.publication.kind",
            "gitlab_release",
            "['github_release']",
        ),
        ("forge.kind", "gitlab", "['github']"),
        (
            "release.trigger",
            "on_push",
            "['conventional_commit', 'version_change']",
        ),
    ] {
        let document = Document::legacy().set(field, &quoted(value));
        document.refuses(field, &["unknown kind ", known]);
    }
}

#[test]
fn test_dynamic_pyproject_version_refuses() {
    let release = parsed(LEGACY).release;
    for (text, part) in [
        (
            "[project]\nname = \"x\"\ndynamic = [\"version\"]\n",
            "dynamic version",
        ),
        (
            "[project]\nname = \"x\"\nversion = \"1.0.0\"\ndynamic = [\"version\"]\n",
            "dynamic version",
        ),
        ("[project]\nname = \"x\"\n", "no static"),
        ("[tool.x]\nversion = \"1.0.0\"\n", "no [project]"),
        ("[project]\nversion = \"1.0\"\n", "MAJOR.MINOR.PATCH"),
        ("[project\n", "not valid TOML"),
    ] {
        value_error(release.read_version(text), part);
    }
    let version = release.read_version("[project]\nversion = \"2.3.4\"\n");
    assert_eq!(version.unwrap(), "2.3.4");
}

#[test]
fn test_semver_scheme_is_a_total_order() {
    let release = parsed(LEGACY).release;
    let mut versions = ["1.10.0", "1.9.9", "0.0.1", "2.0.0", "1.9.10"];
    versions.sort_by_key(|version| release.version_key(version).unwrap());
    assert_eq!(versions, ["0.0.1", "1.9.9", "1.9.10", "1.10.0", "2.0.0"]);
}

#[test]
fn test_command_env_and_argv() {
    let document = Document::legacy().set("release.build.env.1X", "\"y\"");
    document.refuses("release.build.env", &["environment variable name"]);
    let document = Document::legacy().set("release.build.argv", "[]");
    document.refuses("release.build.argv", &["non-empty list"]);
    let document = Document::legacy().set("release.verify.argv", r#"[3, "x"]"#);
    document.refuses("release.verify.argv[0]", &["non-empty string"]);
}

#[test]
fn test_forge_repository_is_owner_name() {
    for value in [
        "workflow-controller",
        "a/b/c",
        "/name",
        "owner/",
        "owner/..",
    ] {
        let document = Document::legacy().set("forge.repository", &quoted(value));
        document.refuses("forge.repository", &["OWNER/NAME"]);
    }
}

#[test]
fn test_only_draft_pull_requests() {
    let field = "milestone_branches.pull_request.draft";
    Document::legacy()
        .set(field, "false")
        .refuses(field, &["Draft"]);
}

#[test]
fn test_switches_must_be_booleans() {
    for (field, value) in [
        ("release.enabled", "\"yes\""),
        ("milestone_branches.enabled", "1"),
    ] {
        let document = Document::legacy().set(field, value);
        document.refuses(field, &["true or false"]);
    }
}

#[test]
fn test_artifact_paths() {
    for path in ["/abs/x.whl", "dist/../x.whl", "dist//x.whl"] {
        let paths = format!("[{}]", quoted(path));
        let document = Document::legacy().set("release.artifacts.paths", &paths);
        document.refuses("release.artifacts.paths[0]", &["relative path"]);
    }
    let field = "release.version_source.path";
    let document = Document::legacy().set(field, "\"../p\"");
    document.refuses(field, &["relative path"]);
    let wheel = "workflow_controller-1.2.3-py3-none-any.whl";
    for checksums in ["dist/SHA256SUMS", "{version}.sums", wheel] {
        let document = Document::legacy()
            .set("release.artifacts.checksums", &quoted(checksums))
            .set(
                "release.artifacts.paths",
                &format!("[{}]", quoted(&format!("dist/{wheel}"))),
            );
        document.refuses("release.artifacts.checksums", &["file name"]);
    }
}

// --------------------------------------------------------------- SwitchesTest

#[test]
fn test_absent_policy_means_both_switches_off() {
    assert!(!milestone_branches_enabled(None));
    assert!(!release_enabled(None));
}

#[test]
fn test_each_switch_is_independent() {
    let policy = Document::legacy()
        .set("milestone_branches.enabled", "false")
        .parse();
    assert!(!milestone_branches_enabled(Some(&policy)));
    assert!(release_enabled(Some(&policy)));
    let policy = Document::legacy().set("release.enabled", "false").parse();
    assert!(milestone_branches_enabled(Some(&policy)));
    assert!(!release_enabled(Some(&policy)));
}

// --------------------------------------------------------------- CommittedTreeReaderTest

/// A temporary directory with a new repository in `repo`.
struct Target {
    folder: PathBuf,
    root: PathBuf,
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Deref for Target {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.root
    }
}

impl Target {
    fn new() -> Self {
        let folder = SystemTempRoot.make_dir("repo-policy-test-").unwrap();
        let root = folder.join("repo");
        fs::create_dir(&root).unwrap();
        let target = Target { folder, root };
        target.git(&["init", "-q"]);
        target
    }

    fn git(&self, args: &[&str]) -> String {
        let done = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["-c", "user.name=Test"])
            .args(["-c", "user.email=test@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "change"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn commit_policy(&self, text: &str) -> String {
        self.write(POLICY_PATH, text);
        self.commit()
    }
}

#[test]
fn test_absent_file_means_disabled() {
    let target = Target::new();
    target.write("README", "x\n");
    target.commit();
    assert!(read_committed_policy(&target, "HEAD").unwrap().is_none());
}

#[test]
fn test_an_uncommitted_policy_is_absent() {
    let target = Target::new();
    target.write("README", "x\n");
    target.commit();
    target.write(POLICY_PATH, LEGACY);
    target.git(&["add", "-A"]);
    assert!(read_committed_policy(&target, "HEAD").unwrap().is_none());
}

#[test]
fn test_reads_git_show_head_and_ignores_working_tree_edits() {
    let target = Target::new();
    target.commit_policy(LEGACY);
    target.write(POLICY_PATH, "not json");
    let policy = read_committed_policy(&target, "HEAD").unwrap().unwrap();
    assert_eq!(policy.raw, LEGACY.as_bytes());

    // The same read by a process whose `git` writes down its arguments.
    let (bin, log) = (target.folder.join("bin"), target.folder.join("log"));
    fs::create_dir(&bin).unwrap();
    let paths = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&paths)
        .map(|folder| folder.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        real.display()
    );
    let recorder = bin.join("git");
    write_program(&recorder, &script);
    let root = target.to_str().unwrap();
    let request = format!(
        r#"{{"op": "policy.calls", "args": [[["repo_policy.read_committed_policy", {}]]]}}"#,
        quoted(root)
    );
    let request_file = target.folder.join("request");
    fs::write(&request_file, request).unwrap();
    let done = Command::new(SHIM)
        .env("PATH", &bin)
        .stdin(fs::File::open(&request_file).unwrap())
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    assert!(done.stdout.starts_with(b"#json\n[{\"ok\":{"), "{done:?}");
    let calls = fs::read_to_string(&log).unwrap();
    let prefix = format!("-C {root} ");
    let reads: Vec<&str> = calls
        .lines()
        .filter_map(|call| call.strip_prefix(&prefix))
        .collect();
    assert_eq!(reads[0], format!("ls-tree -z HEAD -- {POLICY_PATH}"));
    assert!(reads[1].starts_with("cat-file blob "));
    assert_eq!(reads.len(), 2);
}

#[test]
fn test_a_committed_policy_deleted_in_the_worktree_is_still_read() {
    let target = Target::new();
    target.commit_policy(LEGACY);
    fs::remove_file(target.join(POLICY_PATH)).unwrap();
    assert!(read_committed_policy(&target, "HEAD").unwrap().is_some());
}

#[test]
fn test_reads_the_named_revision() {
    let target = Target::new();
    let first = target.commit_policy(LEGACY);
    let off = Document::legacy().set("release.enabled", "false");
    target.commit_policy(&off.encode());
    let enabled = |rev: &str| {
        let policy = read_committed_policy(&target, rev).unwrap();
        policy.unwrap().release.enabled
    };
    assert!(!enabled("HEAD"));
    assert!(enabled(&first));
}

#[test]
fn test_an_inadmissible_committed_policy_refuses() {
    let target = Target::new();
    target.commit_policy(r#"{"schema_version": 2}"#);
    target.write(POLICY_PATH, LEGACY);
    let (_, evidence) = refusal(read_committed_policy(&target, "HEAD"));
    assert_eq!(evidence.get("rev"), Some(&Value::Str("HEAD".to_owned())));
}

#[test]
fn test_a_non_regular_file_refuses() {
    let target = Target::new();
    let file = target.join(POLICY_PATH);
    fs::create_dir(file.parent().unwrap()).unwrap();
    symlink("elsewhere.json", &file).unwrap();
    target.commit();
    let (message, _) = refusal(read_committed_policy(&target, "HEAD"));
    holds(&message, &["not a regular file"]);
}

#[test]
fn test_an_undecidable_read_refuses_never_absent() {
    let target = Target::new();
    for (root, rev) in [
        (&*target, "HEAD"),
        (target.folder.as_path(), "HEAD"),
        (&*target, "no-such-rev"),
    ] {
        let (message, _) = refusal(read_committed_policy(root, rev));
        holds(&message, &["cannot list"]);
    }
}

/// A path that is not UTF-8 reaches Git byte for byte, as in Python.
#[test]
fn a_repository_whose_path_is_not_utf8_is_read() {
    use std::os::unix::ffi::OsStrExt;
    let target = Target::new();
    target.commit_policy(LEGACY);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
    let odd = target.folder.join(name);
    fs::rename(&target.root, &odd).unwrap();
    let raw = read_committed_policy_bytes(&odd, "HEAD").unwrap();
    assert_eq!(raw.as_deref(), Some(LEGACY.as_bytes()));
}

#[test]
fn test_committed_version_reads_the_version_source_at_the_revision() {
    let policy = parsed(LEGACY);
    let target = Target::new();
    target.write(
        "pyproject.toml",
        "[project]\nname = \"x\"\nversion = \"3.1.4\"\n",
    );
    let commit = target.commit();
    target.write(
        "pyproject.toml",
        "[project]\nname = \"x\"\nversion = \"9.9.9\"\n",
    );
    let read = |rev: &str| read_committed_version(&target, &policy, rev);
    assert_eq!(read("HEAD").unwrap(), "3.1.4");
    target.write(
        "pyproject.toml",
        "[project]\nname = \"x\"\ndynamic = [\"version\"]\n",
    );
    target.commit();
    holds(&refusal(read("HEAD")).0, &["dynamic version"]);
    assert_eq!(read(&commit).unwrap(), "3.1.4");
    fs::remove_file(target.join("pyproject.toml")).unwrap();
    target.git(&["add", "-A"]);
    target.git(&["commit", "-q", "--allow-empty", "-m", "gone"]);
    holds(&refusal(read("HEAD")).0, &["does not exist"]);
}

// --------------------------------------------------------------- LegacyPolicyMeaningTest

#[test]
fn test_every_variant_keeps_its_meaning() {
    let green = "milestone_branches.pull_request.ready_requires_green_checks";
    let legacy = Document::legacy;
    for (document, enabled, branches_enabled, checks, format, tags) in [
        (legacy(), true, true, true, "v{version}", &["v1.1.0"][..]),
        (
            legacy().remove("release.abandoned_tags"),
            true,
            true,
            true,
            "v{version}",
            &[],
        ),
        (
            legacy().set("release.enabled", "false"),
            false,
            true,
            true,
            "v{version}",
            &["v1.1.0"],
        ),
        (
            legacy().set("milestone_branches.enabled", "false"),
            true,
            false,
            true,
            "v{version}",
            &["v1.1.0"],
        ),
        (
            legacy().set(green, "false"),
            true,
            true,
            false,
            "v{version}",
            &["v1.1.0"],
        ),
        (
            legacy()
                .set("release.tag_format", "\"release-{version}\"")
                .set("release.abandoned_tags", "[]"),
            true,
            true,
            true,
            "release-{version}",
            &[],
        ),
    ] {
        let policy = document.parse();
        let (release, branches) = (&policy.release, &policy.milestone_branches);
        assert_eq!(release.trigger, "version_change");
        assert_eq!(release.enabled, enabled);
        assert_eq!(release.version_source_kind.as_deref(), Some("pyproject"));
        assert_eq!(
            release.version_source_path.as_deref(),
            Some("pyproject.toml")
        );
        assert_eq!(release.tag_format, format);
        assert_eq!(release.abandoned_tags, tags);
        assert!(release.change_types.is_empty());
        assert!(release.bump_overrides.is_empty());
        assert_eq!(branches.enabled, branches_enabled);
        assert_eq!(branches.ready_requires_green_checks, checks);
        // No merge_method key: a merge commit.
        assert_eq!(branches.merge_method, "merge");
        let version = release.read_version("[project]\nversion = \"1.2.3\"\n");
        assert_eq!(version.unwrap(), "1.2.3");
    }
}

#[test]
fn test_the_conventional_keys_are_refused_under_version_change() {
    for (key, value) in [
        ("change_types", r#"{"feat": "minor"}"#),
        ("bump_overrides", "{}"),
    ] {
        let document = Document::legacy().set(&format!("release.{key}"), value);
        document.refuses("release", &[&format!("unknown key(s) ['{key}']")]);
    }
}

// --------------------------------------------------------------- ConventionalTriggerTest

#[test]
fn test_the_fixture_parses() {
    let release = parsed(&conventional_text()).release;
    assert_eq!(release.trigger, "conventional_commit");
    assert_eq!(release.version_source_kind, None);
}

#[test]
fn test_version_source_is_refused() {
    let field = "release.version_source";
    let document =
        Document::conventional().set(field, r#"{"kind": "pyproject", "path": "pyproject.toml"}"#);
    document.refuses(field, &["the release tags are the version"]);
}

#[test]
fn test_change_types_is_required() {
    let document = Document::conventional().remove("release.change_types");
    document.refuses("release", &["missing required key(s) ['change_types']"]);
    let document = Document::conventional().set("release.change_types", "{}");
    document.refuses("release.change_types", &["at least one entry"]);
}

#[test]
fn test_malformed_change_types() {
    let (table, feat) = ("release.change_types", "release.change_types.feat");
    for (value, field, part) in [
        (r#"[["feat", "minor"]]"#, table, "JSON object"),
        (r#"{"Feat": "minor"}"#, table, "not a lowercase type"),
        (r#"{"feat-x": "minor"}"#, table, "not a lowercase type"),
        (r#"{"": "minor"}"#, table, "not a lowercase type"),
        (
            r#"{"feat": "major"}"#,
            feat,
            "not one of ['minor', 'none', 'patch']",
        ),
        (r#"{"feat": "Minor"}"#, feat, "not one of"),
        (r#"{"feat": null}"#, feat, "not one of"),
        (r#"{"feat": ["minor"]}"#, feat, "not one of"),
        (r#"{"feat": {"bump": "minor"}}"#, feat, "not one of"),
    ] {
        let document = Document::conventional().set(table, value);
        document.refuses(field, &[part]);
    }
}

#[test]
fn test_bump_overrides() {
    let table = "release.bump_overrides";
    let with = |value: &str| Document::conventional().set(table, value);
    for bump in ["major", "minor", "patch", "none"] {
        let release = with(&format!(r#"{{"{COMMIT}": "{bump}"}}"#))
            .parse()
            .release;
        let expected = (COMMIT.to_owned(), bump.to_owned());
        assert_eq!(release.bump_overrides, [expected]);
    }
    assert!(with("{}").parse().release.bump_overrides.is_empty());
    let entry = format!("{table}.{COMMIT}");
    let one = |key: &str, value: &str| format!(r#"{{"{key}": {value}}}"#);
    for (value, field, part) in [
        (format!(r#"["{COMMIT}"]"#), table, "JSON object"),
        (
            one(&COMMIT.to_uppercase(), "\"patch\""),
            table,
            "not a 40-hex commit",
        ),
        (
            one(&COMMIT[..12], "\"patch\""),
            table,
            "not a 40-hex commit",
        ),
        (one("v1.2.3", "\"patch\""), table, "not a 40-hex commit"),
        (one(COMMIT, "[\"patch\"]"), &entry, "not one of"),
        (
            one(COMMIT, "\"huge\""),
            &entry,
            "not one of ['major', 'minor', 'none', 'patch']",
        ),
    ] {
        with(&value).refuses(field, &[part]);
    }
}

#[test]
fn test_version_scheme_other_than_semver() {
    let field = "release.version_scheme";
    let document = Document::conventional().set(field, "\"calver\"");
    document.refuses(field, &["unknown kind ", "['semver']"]);
}

#[test]
fn test_unknown_key_names_the_triggers_keys() {
    let document = Document::conventional().set("release.channel", "\"beta\"");
    let parts = ["unknown key", "'bump_overrides'", "'change_types'"];
    document.refuses("release", &parts);
}

// --------------------------------------------------------------- MergeMethodTest

#[test]
fn test_values() {
    let field = "milestone_branches.pull_request.merge_method";
    for method in ["merge", "squash"] {
        let branches = Document::legacy().set(field, &quoted(method)).branches();
        assert_eq!(branches.merge_method, method);
    }
    for method in ["\"rebase\"", "\"\"", "1", "null"] {
        Document::legacy().set(field, method).refuses(field, &[]);
    }
}

#[test]
fn test_the_cross_field_rule() {
    let field = "milestone_branches.pull_request.merge_method";
    for document in [
        Document::conventional().remove(field),
        Document::conventional().set(field, "\"merge\""),
    ] {
        let part = "only a squash commit carries the pull request title";
        document.refuses(field, &[part]);
        // Either switch off lifts the rule.
        for switch in ["release.enabled", "milestone_branches.enabled"] {
            let branches = document.clone().set(switch, "false").branches();
            assert_eq!(branches.merge_method, "merge");
        }
    }
    let branches = Document::legacy().set(field, "\"merge\"").branches();
    assert_eq!(branches.merge_method, "merge");
}

// --------------------------------------------------------------- ReleaseNotesPolicyTest

#[test]
fn test_absent_means_no_notes_and_the_reference_policy_is_unchanged() {
    assert_eq!(Document::conventional().branches().release_notes, None);
    let reference = parsed(&reference_text());
    assert_eq!(reference.milestone_branches.release_notes, None);
    assert!(!reference.release.uses_release_notes());
}

#[test]
fn test_accepted_paths_and_headings() {
    for path in [
        "docs/milestones/completed/{work_item_id}.md",
        "NOTES.md",
        "docs/{work_item_id}/{work_item_id}.md",
    ] {
        let value = format!(r#"{{"path": "{path}", "heading": "Release notes"}}"#);
        let branches = Document::conventional().set(NOTES, &value).branches();
        let notes = branches.release_notes.unwrap();
        assert_eq!(notes.path, path);
        assert_eq!(notes.heading, "Release notes");
        let expected = path.replace("{work_item_id}", "c3");
        assert_eq!(notes.path_for("c3").unwrap(), expected);
    }
}

#[test]
fn test_refused_values() {
    let (path, heading) = (format!("{NOTES}.path"), format!("{NOTES}.heading"));
    let at_path = |text: &str| format!(r#"{{"path": {}, "heading": "h"}}"#, quoted(text));
    let headed = |text: &str| format!(r#"{{"path": "NOTES.md", "heading": {}}}"#, quoted(text));
    for (value, field, part) in [
        (
            "\"not an object\"".to_owned(),
            NOTES,
            "must be a JSON object",
        ),
        (
            r#"{"path": "NOTES.md"}"#.to_owned(),
            NOTES,
            "missing required",
        ),
        (
            r#"{"path": "NOTES.md", "heading": "h", "x": 1}"#.to_owned(),
            NOTES,
            "unknown key",
        ),
        (
            at_path("/abs/{work_item_id}.md"),
            &path,
            "normalised relative path",
        ),
        (
            at_path("docs/../{work_item_id}.md"),
            &path,
            "normalised relative",
        ),
        (at_path("docs//x.md"), &path, "normalised relative"),
        (at_path("docs\\x.md"), &path, "normalised relative"),
        (at_path("docs/{version}.md"), &path, "does not admit"),
        (at_path("docs/{nope}.md"), &path, "unknown placeholder"),
        (at_path("docs/{work_item_id.md"), &path, "unmatched brace"),
        (at_path(""), &path, "non-empty string"),
        (headed(""), &heading, "non-empty string"),
        (headed("two\nlines"), &heading, "single line"),
        (headed("   "), &heading, "single line"),
    ] {
        let document = Document::conventional().set(NOTES, &value);
        document.refuses(field, &[part]);
    }
}

#[test]
fn test_the_release_notes_placeholder_is_confined_to_the_notes_template() {
    let notes = quoted("pkg {tag}\n\n{release_notes}");
    let document = Document::conventional().set("release.publication.notes", &notes);
    assert!(document.parse().release.uses_release_notes());
    assert!(!Document::conventional()
        .parse()
        .release
        .uses_release_notes());
    let document = Document::conventional;
    let path = format!("{NOTES}.path");
    for (field, document) in [
        (
            "release.publication.title",
            document().set("release.publication.title", "\"{release_notes}\""),
        ),
        (
            "release.build.argv[0]",
            document().set("release.build.argv", r#"["{release_notes}", "-m"]"#),
        ),
        (
            "milestone_branches.branch_format",
            document().set(
                "milestone_branches.branch_format",
                "\"m/{work_item_id}{release_notes}\"",
            ),
        ),
        (
            &path,
            document().set(NOTES, r#"{"path": "{release_notes}.md", "heading": "h"}"#),
        ),
    ] {
        document.refuses(field, &["does not admit"]);
    }
}

// --------------------------------------------------------------- AutoMergePolicyTest

fn with_key(document: Document, key: &str, value: &str) -> Document {
    document.set(&format!("{PULL_REQUEST}.{key}"), value)
}

#[test]
fn test_absent_means_off_and_main_yml() {
    for document in [Document::conventional(), Document::legacy()] {
        let branches = document.branches();
        assert!(!branches.auto_merge);
        assert_eq!(branches.release_workflow, "main.yml");
    }
}

/// The Python test also looks the workflow up among the Controller repository's own.
#[test]
fn test_the_committed_policy_opts_in_to_a_real_publishing_workflow() {
    let branches = parsed(&reference_text()).milestone_branches;
    assert!(branches.auto_merge);
    assert_eq!(branches.release_workflow, "ci.yml");
}

#[test]
fn test_true_with_squash_and_green_checks_is_admitted() {
    for (value, expected) in [("true", true), ("false", false)] {
        let document = with_key(Document::conventional(), "auto_merge", value);
        assert_eq!(document.branches().auto_merge, expected);
    }
    // With releases off there is nothing to wait for, and it is admitted.
    let document = with_key(Document::conventional(), "auto_merge", "true");
    let document = document.set("release.enabled", "false");
    assert!(document.branches().auto_merge);
}

#[test]
fn test_true_needs_squash() {
    let merging = with_key(Document::legacy(), "merge_method", "\"merge\"");
    for document in [Document::legacy(), merging] {
        let field = format!("{PULL_REQUEST}.merge_method");
        let parts = ["when auto_merge is true", "squash-mode"];
        with_key(document.clone(), "auto_merge", "true").refuses(&field, &parts);
        // The same policy without the key is admitted.
        assert!(!document.branches().auto_merge);
    }
}

#[test]
fn test_true_needs_green_checks() {
    let key = "ready_requires_green_checks";
    let document = with_key(Document::conventional(), key, "false");
    let parts = ["must be true when auto_merge is true", "green checks"];
    with_key(document.clone(), "auto_merge", "true")
        .refuses(&format!("{PULL_REQUEST}.{key}"), &parts);
    let branches = with_key(document, "auto_merge", "false").branches();
    assert!(!branches.ready_requires_green_checks);
}

#[test]
fn test_a_non_boolean_is_refused() {
    for value in ["1", "0", "\"true\"", "null", "[]"] {
        let document = with_key(Document::conventional(), "auto_merge", value);
        document.refuses(
            &format!("{PULL_REQUEST}.auto_merge"),
            &["must be true or false"],
        );
    }
}

#[test]
fn test_release_workflow() {
    let with = |value: &str| with_key(Document::conventional(), "release_workflow", value);
    for name in ["main.yml", "release.yaml", "x"] {
        assert_eq!(with(&quoted(name)).branches().release_workflow, name);
    }
    for (value, part) in [
        ("\"\"", "non-empty string"),
        ("\".github/workflows/main.yml\"", "without a '/'"),
        ("\"a/b\"", "without a '/'"),
        ("\"..\"", "without a '/'"),
        ("1", "non-empty string"),
        ("null", "non-empty string"),
    ] {
        with(value).refuses(&format!("{PULL_REQUEST}.release_workflow"), &[part]);
    }
}

// --------------------------------------------------- ReadVersionUnderConventionalCommitTest

#[test]
fn test_read_version_refuses_naming_the_trigger() {
    let release = parsed(&conventional_text()).release;
    value_error(
        release.read_version("[project]\nversion = \"1.2.3\"\n"),
        "the release trigger is 'conventional_commit'",
    );
}

#[test]
fn test_read_committed_version_refuses_without_reading() {
    let policy = parsed(&conventional_text());
    let target = Target::new();
    target.write(
        "pyproject.toml",
        "[project]\nname = \"x\"\nversion = \"3.1.4\"\n",
    );
    target.commit();
    let (message, evidence) = refusal(read_committed_version(&target, &policy, "HEAD"));
    holds(&message, &["'conventional_commit'"]);
    let field = Value::Str("release.trigger".to_owned());
    assert_eq!(evidence.get("field"), Some(&field));
}

// --------------------------------------------------- test_forge_adapter.py, ForgeRegistryTest

#[test]
fn test_registry_keys_equal_the_policy_set() {
    let registered: Vec<&str> = FORGES.iter().map(|adapter| adapter.kind).collect();
    assert_eq!(registered, FORGE_KINDS);
}

/// `BumpTest` of `test_conventional_commit.py` takes its table from this policy: the first test there.
#[test]
fn the_change_types_of_the_policy_give_every_bump() {
    let policy = parse_policy(conventional_text().as_bytes()).unwrap();
    let mut types = policy.release.change_types;
    types.sort();
    let expected = [
        ("build", "patch"),
        ("chore", "none"),
        ("ci", "none"),
        ("docs", "none"),
        ("feat", "minor"),
        ("fix", "patch"),
        ("perf", "patch"),
        ("refactor", "patch"),
        ("revert", "patch"),
        ("style", "patch"),
        ("test", "none"),
    ];
    assert_eq!(
        types,
        expected.map(|(kind, bump)| (kind.to_owned(), bump.to_owned()))
    );
    let table = types.into_iter().collect();
    for (kind, bump) in expected {
        for title in [format!("{kind}: x"), format!("{kind}(scope): x (#3)")] {
            assert_eq!(
                conventional_commit::bump(&title, &table).unwrap(),
                bump,
                "{title}"
            );
        }
    }
}
