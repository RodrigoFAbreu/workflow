//! Tests of `managed_repo` under the names of `tests/test_managed_repo.py`, with a fake Manager and
//! a protocol script that only describes itself. The `c10-managed-*` parity cases compare the rest.

mod target_repo;

use std::path::Path;

use serde_json::{json, Value as Json};
use workflow_core::pyfmt::digest::sha256_hex;

use target_repo::{Answer, Target, PROTOCOL};

/// Answers `describe` with the release and the major of `answer.json`.
const DESCRIBE: &str = r#"import json
with open("answer.json", encoding="utf-8") as handle:
    release, major = json.load(handle)
names = ("operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
         "reserved_result_kinds", "error_codes")
print(json.dumps({
    "protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": release,
    "operation": "describe", "ok": True, "result": {
        "workflow_release": release, "protocol_version": "1.0", "supported_protocol_majors": [major],
        "supported_governing_versions": ["2.2"], "capabilities": {name: [name] for name in names}}}))
"#;

const MANIFEST: &str = ".workflow-manager/installation.json";

fn record(version: &str, profile: &str) -> Json {
    let managed = json!({ PROTOCOL: {"sha256": sha256_hex(DESCRIBE.as_bytes())} });
    json!({"schema_version": 1, "workflow_version": version, "profile": profile, "managed": managed})
}

/// A protocol target of `version`, with its Manager.
fn managed(version: &str, profile: &str) -> (Target, String) {
    let target = Target::new();
    target.write(PROTOCOL, DESCRIBE);
    target.write("answer.json", json!([version, 1]).to_string());
    target.record(&record(version, profile));
    let manager = stub(&target, 0, 0, "", "");
    (target, manager)
}

fn stub(target: &Target, verify: i32, status: i32, said: &str, status_said: &str) -> String {
    let body = format!(
        "if [ \"$1\" = verify ]; then echo '{said}'; exit {verify}; fi\n\
         echo '{status_said}'; exit {status}"
    );
    let path = target.executable(target.dir.join("workflow-manager"), &body);
    path.to_str().unwrap().to_owned()
}

fn call(target: &Target, name: &str, path: impl AsRef<Path>, manager: Option<&str>) -> Answer {
    let path = path.as_ref().to_str().unwrap();
    let args = match name {
        "inspect" | "inspect_for_resume" => json!([name, path, manager]),
        _ => json!([name, path]),
    };
    target.call("managed.call", args, json!({}))
}

fn inspect(target: &Target, manager: &str) -> Answer {
    call(target, "inspect", &target.root, Some(manager))
}

fn refused(answer: &Answer, class: &str) -> Json {
    let (found, _, evidence) = answer.refusal();
    assert_eq!(found, class, "{evidence}");
    evidence
}

fn canonical(path: &Path) -> String {
    path.canonicalize().unwrap().to_str().unwrap().to_owned()
}

mod clean_managed_repository_test {
    use super::*;

    #[test]
    fn test_stub_manager_admits_a_clean_managed_repository() {
        let (target, manager) = managed("2.7.0", "full");
        let found = inspect(&target, &manager).json();
        assert_eq!(found["root"], canonical(&target.root));
        assert_eq!(found["workflow_version"], "2.7.0");
        assert_eq!(found["profile"], "full");
        assert_eq!(found["verify"]["returncode"], 0);
        assert_eq!(found["status"]["returncode"], 0);
        assert_eq!(found["manifest"], record("2.7.0", "full"));
    }
}

mod unmanaged_repository_test {
    use super::*;

    #[test]
    fn test_bare_git_repo_refuses_unmanaged() {
        let target = Target::new();
        let answer = call(&target, "inspect", &target.root, None);
        let evidence = refused(&answer, "UnmanagedRepositoryError");
        assert_eq!(evidence["root"], canonical(&target.root));
    }

    #[test]
    fn test_non_repository_refuses_not_a_repository() {
        let target = Target::new();
        let answer = call(&target, "inspect", target.tmp(), None);
        refused(&answer, "NotARepositoryError");
    }
}

mod malformed_manifest_test {
    use super::*;

    fn malformed(manifest: &str) -> Json {
        let target = Target::new();
        target.write(MANIFEST, manifest);
        let answer = call(&target, "inspect", &target.root, None);
        refused(&answer, "MalformedInstallationManifestError")
    }

    fn without(field: &str) -> String {
        let mut record = record("2.7.0", "full");
        record.as_object_mut().unwrap().remove(field);
        record.to_string()
    }

    #[test]
    fn test_truncated_manifest_refuses_malformed() {
        malformed("{not valid json");
    }

    #[test]
    fn test_schema_version_absent_refuses_malformed() {
        assert_eq!(
            malformed(&without("schema_version"))["schema_version"],
            Json::Null
        );
    }

    #[test]
    fn test_schema_version_wrong_value_refuses_malformed() {
        let evidence = malformed(r#"{"schema_version": 2}"#);
        assert_eq!(evidence["schema_version"], 2);
    }

    #[test]
    fn test_missing_workflow_version_refuses_malformed() {
        malformed(&without("workflow_version"));
    }

    #[test]
    fn test_missing_profile_refuses_malformed() {
        malformed(&without("profile"));
    }
}

mod workflow_manager_unavailable_test {
    use super::*;

    #[test]
    fn test_missing_executable_refuses_unavailable() {
        let (target, _) = managed("2.7.0", "full");
        let answer = inspect(&target, "/does/not/exist");
        refused(&answer, "WorkflowManagerUnavailableError");
    }

    #[test]
    fn test_env_var_missing_executable_refuses_unavailable() {
        let (mut target, _) = managed("2.7.0", "full");
        target.set("WORKFLOW_CONTROLLER_WORKFLOW_MANAGER", "/does/not/exist");
        let answer = call(&target, "inspect", &target.root, None);
        let evidence = refused(&answer, "WorkflowManagerUnavailableError");
        assert_eq!(evidence["source"], "WORKFLOW_CONTROLLER_WORKFLOW_MANAGER");
    }
}

mod drifted_installation_test {
    use super::*;

    #[test]
    fn test_stub_manager_nonzero_both_refuses_drifted_with_evidence() {
        let (target, _) = managed("2.7.0", "full");
        let manager = stub(&target, 2, 1, "verify: drift detected", "drifted");
        let evidence = refused(&inspect(&target, &manager), "DriftedInstallationError");
        assert_eq!(evidence["verify"]["returncode"], 2);
        assert_eq!(evidence["verify"]["stdout"], "verify: drift detected\n");
        assert_eq!(evidence["status"]["returncode"], 1);
        assert_eq!(evidence["status"]["stdout"], "drifted\n");

        let found = call(&target, "inspect_for_resume", &target.root, Some(&manager)).json();
        assert_eq!(found["drift"]["code"], "DRIFTED_INSTALLATION");
        assert_eq!(found["drift"]["evidence"], evidence);
        assert_eq!(found["target_protocol"], Json::Null);
    }

    #[test]
    fn test_asymmetric_status_zero_verify_nonzero_still_refuses_drifted() {
        let (target, _) = managed("2.7.0", "full");
        let manager = stub(&target, 2, 0, "", "");
        let evidence = refused(&inspect(&target, &manager), "DriftedInstallationError");
        assert_eq!(evidence["verify"]["returncode"], 2);
        assert_eq!(evidence["status"]["returncode"], 0);
    }
}

mod unsupported_workflow_version_test {
    use super::*;

    /// The evidence of the refusal of a release that ships no protocol script.
    fn unsupported(version: &str) -> Json {
        let (target, manager) = managed(version, "full");
        let mut record = record(version, "full");
        record["managed"] = json!({});
        target.record(&record);
        refused(
            &inspect(&target, &manager),
            "UnsupportedWorkflowVersionError",
        )
    }

    #[test]
    fn test_supported_lines_and_validated_releases() {
        let target = Target::new();
        let found = target
            .call("managed.call", json!(["managed_constants"]), json!({}))
            .json();
        assert_eq!(found["SUPPORTED_WORKFLOW_LINES"], json!(["2.5", "2.6"]));
        assert_eq!(
            found["VALIDATED_WORKFLOW_RELEASES"],
            json!(["2.5.1", "2.6.0"])
        );
        assert_eq!(found["REFERENCE_WORKFLOW_RELEASE"], "2.5.1");
    }

    /// Python admits both in legacy mode, which is not ported (D-031).
    #[test]
    fn test_reference_release_2_5_1_is_admitted() {
        assert_eq!(unsupported("2.5.1")["reason"], "workflow_release_dropped");
    }

    #[test]
    fn test_2_6_0_is_admitted() {
        let (target, manager) = managed("2.6.0", "full");
        let answer = inspect(&target, &manager);
        let evidence = refused(&answer, "UnsupportedWorkflowVersionError");
        assert_eq!(evidence["reason"], "workflow_release_dropped");
    }

    #[test]
    fn test_2_7_0_without_a_protocol_script_refuses_no_protocol() {
        let evidence = unsupported("2.7.0");
        assert_eq!(evidence["observed_workflow_version"], "2.7.0");
        assert_eq!(evidence["supported_workflow_lines"], json!(["2.5", "2.6"]));
        assert_eq!(evidence["reason"], "no_protocol");
    }

    #[test]
    fn test_2_6_1_refuses_unvalidated() {
        let evidence = unsupported("2.6.1");
        assert_eq!(evidence["observed_workflow_version"], "2.6.1");
        assert_eq!(evidence["reason"], "unvalidated_release");
        let releases = json!(["2.5.1", "2.6.0"]);
        assert_eq!(evidence["validated_workflow_releases"], releases);
    }

    #[test]
    fn test_2_4_0_refuses_outside_supported_line() {
        let evidence = unsupported("2.4.0");
        assert_eq!(evidence["reference_workflow_release"], "2.5.1");
        assert_eq!(evidence["reason"], "outside_supported_line");
    }

    #[test]
    fn test_2_3_1_the_superseded_baseline_refuses_outside_supported_line() {
        assert_eq!(unsupported("2.3.1")["reason"], "outside_supported_line");
    }

    #[test]
    fn test_non_dotted_version_refuses_outside_supported_line_never_prefix_matched() {
        for version in ["latest", ""] {
            assert_eq!(unsupported(version)["reason"], "outside_supported_line");
        }
    }

    #[test]
    fn test_2_5_0_a_real_distributed_release_refuses_unvalidated() {
        assert_eq!(unsupported("2.5.0")["reason"], "unvalidated_release");
    }

    #[test]
    fn test_req_t18b_same_inventory_unvalidated_release_refuses_before_any_inventory_read() {
        assert_eq!(unsupported("2.5.2")["reason"], "unvalidated_release");
    }
}

mod install_profile_pair_test {
    use super::*;

    #[test]
    fn test_runtime_profile_at_2_5_1_is_admitted() {
        let (target, manager) = managed("2.7.0", "runtime");
        assert_eq!(inspect(&target, &manager).json()["profile"], "runtime");
    }

    #[test]
    fn test_unknown_profile_at_2_5_1_refuses_naming_observed_and_supported_set() {
        let (target, manager) = managed("2.7.0", "mystery");
        let evidence = refused(
            &inspect(&target, &manager),
            "UnsupportedInstallProfileError",
        );
        assert_eq!(evidence["observed_profile"], "mystery");
        assert_eq!(evidence["observed_workflow_version"], "2.7.0");
        assert_eq!(evidence["supported_profiles"], json!(["full", "runtime"]));
    }

    #[test]
    fn test_unsupported_profile_refusal_precedes_any_workflow_state_read() {
        let (target, manager) = managed("2.7.0", "mystery");
        target.write("docs/ai-workflow/WORKFLOW_STATE.json", "{not valid json");
        refused(
            &inspect(&target, &manager),
            "UnsupportedInstallProfileError",
        );
    }
}

mod installed_workflow_version_test {
    use super::*;

    #[test]
    fn test_it_reads_the_declared_release_without_the_manager() {
        let mut target = Target::new();
        target.set("WORKFLOW_CONTROLLER_WORKFLOW_MANAGER", "/does/not/exist");
        target.record(&record("2.6.0", "full"));
        let answer = call(&target, "installed_workflow_version", &target.root, None);
        assert_eq!(
            (answer.tag.as_str(), answer.text.as_str()),
            ("#str", "2.6.0")
        );
    }

    #[test]
    fn test_a_missing_or_malformed_manifest_is_the_parser_s_own_refusal() {
        let target = Target::new();
        let read = |target: &Target| {
            call(target, "installed_workflow_version", &target.root, None)
                .refusal()
                .0
        };
        assert_eq!(read(&target), "UnmanagedRepositoryError");
        target.write(MANIFEST, r#"{"schema_version": 2}"#);
        assert_eq!(read(&target), "MalformedInstallationManifestError");
    }
}

/// A step was admitted, and then a script of the Workflow changed.
#[test]
fn a_changed_script_is_named_in_the_text_of_the_change() {
    let (target, manager) = managed("2.7.0", "full");
    let found = inspect(&target, &manager).json();
    target.write(PROTOCOL, format!("{DESCRIBE}# another\n"));
    let root = canonical(&target.root);
    let admitted =
        json!({"version": "2.7.0", "release": "2.7.0", "digests": found["script_digests"]});
    let args = json!(["refuse_changed_release", root, {"action": "none"}, [], admitted]);
    let (class, message, evidence) = target.call("job.call", args, json!({})).refusal();
    assert_eq!(class, "WorkflowReleaseChangedError");
    let start = format!(
        "{root}'s Workflow identity changed since this step was admitted under Workflow 2.7.0; managed \
         scripts changed: {PROTOCOL} (the Workflow script {PROTOCOL} differs"
    );
    assert!(message.starts_with(&start), "{message}");
    assert_eq!(evidence["changed_scripts"], json!([PROTOCOL]));
}
