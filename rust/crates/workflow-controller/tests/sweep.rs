//! Tests of the Python Controller that no other file here has, each under its own name. The ledger's
//! `sweep.toml` names the class that each belongs to.

mod target_repo;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};
use workflow_controller::decision::AUTOMATIC_TRIPLES;
use workflow_controller::evidence::STATE_REL_PATH;
use workflow_controller::protocol::KNOWN_ACTION_IDS;
use workflow_controller::review_mode::{worker_families, SAME_PROVIDER_HARNESS};
use workflow_controller::routing::{self, RouteOverrides, RoutingOptions};
use workflow_controller::target_state::{read, select_work_item};
use workflow_controller::value::{loads, Value};
use workflow_controller::{
    anchor, claude_build, harness, milestone_branch, protocol_schema, repo_policy, review,
    usage_record, workflow_contract,
};

use target_repo::Target;

/// `test_route_select.py::FamilyRuleTest`: tests/route_select.rs shows which entry is chosen.
#[test]
fn test_a_chosen_entrys_family_is_in_the_worker_families() {
    let families = |role: serde_json::Value| {
        let section = json!({
            "default": {"model": "claude-sonnet-5-5"},
            "roles": {"milestone-implement": role},
        });
        let section = loads(&section.to_string()).unwrap();
        let unknown = routing::UnknownKeys::Ignore;
        let config = routing::validate_routing_mapping(&section, "t", "", false, unknown);
        let options = RoutingOptions {
            overrides: RouteOverrides {
                config: Some(config.unwrap().0),
                ..Default::default()
            },
            harness_models: vec![("codex".into(), vec!["claude-sonnet-5-5".into()])],
            ..Default::default()
        };
        let options = RoutingOptions::new(options).unwrap();
        let families = worker_families(&options).unwrap();
        for route in options.chain("milestone-implement").unwrap() {
            assert!(families.contains(harness::get(&route.harness).unwrap().family));
        }
        families
    };
    let model = "claude-sonnet-5-5";
    let codex = json!({"harness": "codex", "model": model});
    let chain = json!({"model": model, "fallback": [codex]});
    assert_eq!(families(chain), BTreeSet::from(["anthropic", "openai"]));
    let alone = json!({"model": model});
    assert_eq!(families(alone), BTreeSet::from(["anthropic"]));
}

/// `test_functional_select.py::IndependenceTest`: a functional tester is no worker.
#[test]
fn test_a_second_entry_codex_tester_changes_no_worker_family() {
    let model = "claude-sonnet-5-5";
    let codex = json!({"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"});
    let tester =
        json!({"harness": "claude-code", "model": model, "effort": "high", "fallback": [codex]});
    let section = json!({"default": {"model": model}, "roles": {"functional-tester": tester}});
    let section = loads(&section.to_string()).unwrap();
    let unknown = routing::UnknownKeys::Ignore;
    let config = routing::validate_routing_mapping(&section, "t", "", false, unknown);
    let options = RoutingOptions::new(RoutingOptions {
        overrides: RouteOverrides {
            config: Some(config.unwrap().0),
            ..Default::default()
        },
        ..Default::default()
    });
    let options = options.unwrap();
    assert_eq!(options.chain("functional-tester").unwrap().len(), 2);
    let families = worker_families(&options).unwrap();
    assert_eq!(
        families,
        worker_families(&RoutingOptions::default()).unwrap()
    );
    assert!(!families.contains(harness::get("codex").unwrap().family));
}

/// `test_routing.py`: every command of the launch table has a role, and no role is of another one.
#[test]
fn test_every_launchable_command_has_a_role() {
    let launched: BTreeSet<&str> = AUTOMATIC_TRIPLES
        .iter()
        .map(|(_, _, command)| command.trim_start_matches('/'))
        .collect();
    let with_role: BTreeSet<&str> = routing::ROLE_BY_COMMAND_STEM
        .iter()
        .map(|(stem, _)| *stem)
        .collect();
    assert_eq!(launched, with_role);
}

/// Every path below `root` with what a write would change.
fn contents(root: &Path) -> BTreeMap<PathBuf, (u64, i64, i64, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let bytes = match meta.is_file() {
                true => fs::read(&path).unwrap(),
                false => Vec::new(),
            };
            let seen = (meta.ino(), meta.mtime(), meta.mtime_nsec(), bytes);
            if meta.is_dir() {
                folders.push(path.clone());
            }
            found.insert(path, seen);
        }
    }
    found
}

/// `test_target_state.py::ReadOnlySourceScanTest` looks for a write in the source.
#[test]
fn reading_the_target_state_writes_nothing() {
    let target = Target::new();
    let item =
        json!({"work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.1"});
    let state =
        json!({"schema_version": 1, "active_work_item_id": "wi-1", "work_items": {"wi-1": item}});
    target.write(STATE_REL_PATH, state.to_string());
    let before = contents(&target.root);
    let snapshot = read(&target.root).unwrap();
    select_work_item(&snapshot, None).unwrap();
    assert!(select_work_item(&snapshot, Some("none")).is_err());
    target.write(STATE_REL_PATH, "{");
    let damaged = contents(&target.root);
    assert!(before != damaged, "a write is seen");
    assert!(read(&target.root).is_err());
    assert!(contents(&target.root) == damaged);
}

/// `test_harness.py`: DeclaredModelsAndEffortsTest and PinnedDeclarationsTest, what a review takes from the adapters.
#[test]
fn a_review_harness_agrees_with_its_adapter() {
    let names: BTreeSet<_> = review::HARNESSES.iter().map(|own| own.name).collect();
    let adapters = harness::REVIEWER_FAMILY.iter().map(|(name, _)| *name);
    assert_eq!(names, adapters.collect());
    for own in review::HARNESSES {
        let adapter = harness::get(own.name).unwrap();
        assert_eq!(own.verdict_family, adapter.family);
    }
    let codex = (
        &harness::CODEX,
        review::PINNED_VERSION,
        review::DEFAULT_MODEL,
        review::DEFAULT_EFFORT,
    );
    let claude = (
        &harness::CLAUDE_CODE,
        review::CLAUDE_PINNED_VERSION,
        review::CLAUDE_DEFAULT_MODEL,
        review::CLAUDE_DEFAULT_EFFORT,
    );
    for (adapter, pinned, model, effort) in [codex, claude] {
        assert_eq!(adapter.pinned_version, pinned);
        assert!(adapter.models.contains(&model));
        assert!(adapter.efforts.contains(&effort));
    }
    assert_eq!(harness::CLAUDE_CODE.efforts, review::CLAUDE_EFFORTS);
}

/// `test_harness.py::PinnedDeclarationsTest.test_worker_declarations`.
#[test]
fn test_worker_declarations() {
    let worker = harness::worker_adapter();
    let families = worker_families(&RoutingOptions::default()).unwrap();
    assert_eq!(families, BTreeSet::from([worker.family]));
    assert_eq!(Some(SAME_PROVIDER_HARNESS), worker.reviewer_name);
}

/// `test_workflow_contract.py::OwnershipTagVariableTest`.
#[test]
fn test_the_variable_name_is_the_anchors() {
    assert_eq!(workflow_contract::OWNERSHIP_VAR, anchor::OWNERSHIP_VAR);
}

/// `test_protocol_schema.py::VendoredSchemaTest`: the digest of the published schema, the actions that protocol 1.2
/// added, and a status of `verify` that is not listed.
#[test]
fn the_schema_is_the_published_one() {
    let digest = Sha256::digest(include_bytes!("../src/protocol_schema.json"));
    let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(
        digest,
        "c203f2b263a3060be1e1f41d478bebd60c1a40302de9daecf7fe7cc97d5af52c"
    );
    for id in [
        "acceptance.satisfy",
        "functional.evidence.external",
        "implementation.resume",
        "implementation.satisfy",
        "legacy.retire",
        "plan.satisfy",
        "pr.apply_review",
        "pr.review.external",
    ] {
        assert!(KNOWN_ACTION_IDS.contains(id), "{id}");
    }
    let status = "#/$defs/results/properties/verify/properties/checks/items/properties/status";
    let mut values: Vec<_> = protocol_schema::schema().enum_at(status).unwrap();
    values.sort_by_key(|value| format!("{value:?}"));
    assert_eq!(
        values,
        ["fail", "pass", "skip", "warn"].map(|text| Value::Str(text.into()))
    );
    assert!(protocol_schema::open_enums().contains(&status));
}

/// `test_repo_policy.py::AutoMergePolicyTest`: tests/repo_policy.rs has the tests of the policy itself.
#[test]
fn test_the_predicates_read_the_binding_snapshot() {
    let record = |auto_merge: Option<bool>| {
        let mut pull_request =
            json!({"draft": true, "ready_requires_green_checks": true, "merge_method": "squash"});
        if let Some(value) = auto_merge {
            pull_request["auto_merge"] = value.into();
        }
        if auto_merge == Some(true) {
            pull_request["release_workflow"] = "ci.yml".into();
        }
        let policy = json!({
            "schema_version": 1,
            "trunk": {"branch": "main", "remote": "origin"},
            "forge": {"kind": "github", "repository": "o/r"},
            "milestone_branches": {
                "enabled": true,
                "branch_format": "milestone/{work_item_id}",
                "pull_request": pull_request,
            },
            "release": {
                "enabled": true,
                "trigger": "conventional_commit",
                "change_types": {"feat": "minor", "fix": "patch"},
                "version_scheme": "semver",
                "tag_format": "v{version}",
                "abandoned_tags": [],
                "build": {"kind": "command", "argv": ["build", "{tag}"]},
                "verify": {"kind": "command", "argv": ["verify", "{artifact}"]},
                "artifacts": {"paths": ["dist/{version}.whl"], "checksums": "SHA256SUMS"},
                "publication": {"kind": "github_release", "title": "{tag}", "notes": "n {tag}"},
            },
        });
        let policy = repo_policy::parse_policy(policy.to_string().as_bytes()).unwrap();
        Value::Dict(vec![
            ("work_item_id".into(), Value::Str("w".into())),
            ("policy".into(), milestone_branch::policy_snapshot(&policy)),
        ])
    };
    let on = milestone_branch::Context::new("/", "/");
    let mut off = milestone_branch::Context::new("/", "/");
    assert!(on.auto_merge);
    off.auto_merge = false;
    let applies = |record: &Value, ctx| milestone_branch::auto_merge_applies(record, ctx).unwrap();
    let waits = |record: &Value| milestone_branch::release_wait_applies(record).unwrap();

    let opted_in = record(Some(true));
    assert!(applies(&opted_in, &on));
    assert!(!applies(&opted_in, &off));
    assert!(waits(&opted_in));
    for bound in [record(None), record(Some(false))] {
        assert!(!applies(&bound, &on));
        assert!(!applies(&bound, &off));
        assert!(!waits(&bound));
    }
}

/// `test_usage_record.py::PriceTableTest`: tests/usage_record.rs has these models as texts.
#[test]
fn the_default_models_of_reviews_and_probes_have_a_price() {
    let prices = usage_record::prices().unwrap();
    for model in [
        review::DEFAULT_MODEL,
        review::CLAUDE_DEFAULT_MODEL,
        claude_build::PROBE_MODEL,
    ] {
        assert!(
            prices.get("models").unwrap().get(model).is_some(),
            "{model}"
        );
    }
}
