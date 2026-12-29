//! `tests/test_protocol.py`: the protocol client, under the names of the Python tests. A small
//! script stands in for the Workflow; `real_scripts` runs the frozen one.

#[path = "../../workflow-core/tests/frozen/mod.rs"]
mod frozen;
mod target_repo;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use serde_json::{json, Value as Json};
use target_repo::{real, Answer, Target, HANDOFF, NATIVE, PROTOCOL};
use workflow_controller::protocol::{
    managed_word, protocol_script_listed, qualifying_script_keys, Check, Verify,
    NATIVE_EXECUTABLE_KEY,
};
use workflow_controller::value::{loads, Value};
use workflow_controller::workflow_contract;
use workflow_core::pyfmt::digest::sha256_hex;

const STATE: &str = "scripts/workflow_state.py";
const BODY: &str = "#!/bin/sh\necho native\n";
/// The mark that the script leaves beside the repository when it runs.
const MARK: &str = "ran";

fn describe() -> Json {
    let names = [
        "operations",
        "dispositions",
        "action_ids",
        "artifact_kinds",
        "external_result_kinds",
        "reserved_result_kinds",
        "error_codes",
    ];
    let capabilities: serde_json::Map<String, Json> = names
        .iter()
        .map(|name| ((*name).to_owned(), json!([name])))
        .collect();
    json!({"workflow_release": "2.12.0", "protocol_version": "1.0", "supported_protocol_majors": [1],
           "supported_governing_versions": ["2.2"], "capabilities": capabilities})
}

fn envelope(operation: &str, result: Json) -> Json {
    json!({"protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": "2.12.0",
           "operation": operation, "ok": true, "result": result})
}

fn refusal(operation: &str, code: &str) -> Json {
    let mut document = envelope(operation, json!(null));
    document.as_object_mut().unwrap().remove("result");
    document["ok"] = json!(false);
    document["error"] = json!({"code": code, "message": "no", "retryable": false, "native": null});
    document
}

fn basis() -> Json {
    json!({"work_item_id": "demo", "state_revision": 1, "state_identity": "s", "phase": "P", "head": null,
           "checkpoints": {}})
}

/// A Workflow script that prints `out` and `err`, exits with `exit` and keeps its arguments.
fn printing(out: &str, err: &str, exit: i32) -> String {
    format!(
        "import json, os, sys\nopen(os.path.join(os.path.dirname(os.getcwd()), '{MARK}'), 'w').write(json.dumps(sys.argv[1:]))\n\
         sys.stdout.write({out})\nsys.stderr.write({err})\nsys.exit({exit})\n",
        out = json!(out),
        err = json!(err)
    )
}

fn target_with(script: &str) -> Target {
    let target = Target::new();
    target.install(&[(PROTOCOL, script), (STATE, "STATE = 1\n")]);
    target
}

fn answering(document: &Json, exit: i32) -> Target {
    target_with(&printing(&document.to_string(), "", exit))
}

/// The arguments that the script got after the root, and the mark is gone.
fn arguments(target: &Target) -> Json {
    let mark = target.dir.join(MARK);
    let arguments: Json = serde_json::from_str(&fs::read_to_string(&mark).unwrap()).unwrap();
    fs::remove_file(mark).unwrap();
    let (head, rest) = arguments.as_array().unwrap().split_at(4);
    assert_eq!(
        json!(head),
        json!(["--protocol-major", "1", "--repo-root", target.text()])
    );
    json!(rest)
}

fn nothing_ran(target: &Target) {
    assert!(!target.dir.join(MARK).exists(), "the script ran");
}

fn invalid(answer: &Answer) -> String {
    let (class, _, evidence) = answer.refusal();
    assert_eq!(class, "WorkflowProtocolFailedError");
    assert_eq!(
        evidence["reason"], "protocol_envelope_invalid",
        "{evidence}"
    );
    evidence["problem"].as_str().unwrap().to_owned()
}

mod qualifying_keys {
    use super::*;

    #[test]
    fn only_one_segment_scripts_py_files_qualify() {
        let managed = r#"{"scripts/b.py": 1, "scripts/a.py": 1, "scripts/a_test.py": 1, "scripts/.py": 1,
            "scripts/p/m.py": 1, "scripts/../x.py": 1, "a.py": 1, "scripts/a.sh": 1, "scripts/workflow": 1,
            "scripts/workflow.sh": 1, "Scripts/workflow": 1}"#;
        let keys = qualifying_script_keys(&loads(managed).unwrap());
        assert_eq!(keys, ["scripts/a.py", "scripts/b.py", "scripts/workflow"]);
        assert!(!protocol_script_listed(&loads(managed).unwrap()));
        assert!(protocol_script_listed(
            &loads(&json!({PROTOCOL: {}}).to_string()).unwrap()
        ));
        assert_eq!(managed_word(["scripts/a.py", NATIVE]), "managed files");
        assert_eq!(managed_word(["scripts/a.py"]), "managed scripts");
    }

    #[test]
    fn an_absent_or_non_object_managed_lists_nothing() {
        for managed in [
            Value::None,
            Value::List(vec![Value::Str(PROTOCOL.into())]),
            Value::int(1),
        ] {
            assert_eq!(qualifying_script_keys(&managed), Vec::<String>::new());
        }
    }
}

mod script_set {
    use super::*;

    #[test]
    fn a_file_the_record_does_not_list_is_neither_copied_nor_digested_nor_refused() {
        let list =
            "import os\nprint(sorted(os.listdir(os.path.dirname(os.path.abspath(__file__)))))";
        let target = target_with(list);
        target.write("scripts/extra.py", "x");
        symlink("extra.py", target.root.join("scripts/link.py")).unwrap();
        let (_, _, evidence) = target.protocol("describe", &[], json!({})).refusal();
        assert_eq!(
            evidence["stdout_tail"],
            "['workflow_protocol.py', 'workflow_state.py']\n"
        );
        let digests = target.protocol("managed_digests", &[], json!({})).json();
        assert_eq!(digests.as_object().unwrap().len(), 2);
    }

    #[test]
    fn a_managed_symlink_is_refused_naming_it() {
        let target = answering(&envelope("describe", describe()), 0);
        let path = target.root.join(STATE);
        fs::rename(&path, target.root.join("scripts/real.txt")).unwrap();
        symlink("real.txt", &path).unwrap();
        let (_, message, evidence) = target
            .protocol("run", &[json!("describe")], json!({}))
            .refusal();
        assert_eq!(
            (&evidence["reason"], &evidence["path"]),
            (&json!("protocol_script_modified"), &json!(STATE))
        );
        assert!(message.contains(STATE));
        nothing_ran(&target);
    }

    #[test]
    fn a_missing_managed_file_and_a_directory_are_refused_naming_it() {
        let target = answering(&envelope("describe", describe()), 0);
        let path = target.root.join(STATE);
        fs::remove_file(&path).unwrap();
        let refused = |problem: &str| {
            let (_, message, evidence) = target.protocol("describe", &[], json!({})).refusal();
            assert!(message.contains(problem), "{message}");
            assert_eq!(evidence["path"], STATE);
            nothing_ran(&target);
        };
        refused("No such file or directory");
        fs::create_dir(&path).unwrap();
        refused("is not a regular file");
        fs::remove_dir(&path).unwrap();
        // A pipe must not be waited for.
        assert!(target
            .command("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        refused("is not a regular file");
    }

    #[test]
    fn a_nested_or_traversal_key_is_never_copied_or_written_outside() {
        let document = envelope("describe", describe());
        let target = answering(&document, 0);
        let mut managed = json!({"scripts/pkg/mod.py": {}, "scripts/../escape.py": {}});
        managed[PROTOCOL] = json!({"sha256": target.digest(PROTOCOL)});
        target.record(&json!({ "managed": managed }));
        let digests = target
            .protocol("run", &[json!("describe")], json!({}))
            .json()["digests"]
            .take();
        assert_eq!(
            digests.as_object().unwrap().keys().collect::<Vec<_>>(),
            [PROTOCOL]
        );
    }

    #[test]
    fn an_absent_or_non_object_managed_field_is_no_protocol() {
        let target = answering(&envelope("describe", describe()), 0);
        for record in [
            json!({}),
            json!({"managed": [PROTOCOL]}),
            json!({"managed": "x"}),
            json!([]),
            json!({"managed": {STATE: {}}}),
        ] {
            target.record(&record);
            assert_eq!(
                target.protocol("describe", &[], json!({})).reason(),
                "no_protocol"
            );
        }
        nothing_ran(&target);
    }

    #[test]
    fn an_unreadable_record_is_refused_not_read_as_absent() {
        let target = answering(&envelope("describe", describe()), 0);
        for text in [&b"{not json"[..], b"", b"\xff{}"] {
            target.write(".workflow-manager/installation.json", text);
            let answer = target.protocol("describe", &[], json!({}));
            assert_eq!(answer.reason(), "protocol_installation_unreadable");
        }
    }

    #[test]
    fn a_script_changed_between_the_check_and_the_run_is_not_the_one_run() {
        let mut target = Target::new();
        target.install(&[(PROTOCOL, "print('checked')"), ("scripts/b.py", "")]);
        // The first Git call comes after the read and before the run.
        let git = real("git");
        let changed = target.root.join(PROTOCOL);
        let body = format!(
            "echo \"print('changed')\" > '{}'\nexec '{git}' \"$@\"",
            changed.display()
        );
        let folder = target.dir.join("bin");
        target.executable(folder.join("git"), &body);
        target.path_first(&folder);
        let (_, message, evidence) = target.protocol("describe", &[], json!({})).refusal();
        assert!(
            message.contains("stdout is not exactly one JSON document"),
            "{message}"
        );
        assert_eq!(evidence["stdout_tail"], "checked\n");
        assert_eq!(fs::read_to_string(&changed).unwrap(), "print('changed')\n");
    }

    #[test]
    fn expected_digests_are_compared_with_the_bytes_copied_for_execution() {
        let target = answering(&envelope("describe", describe()), 0);
        let expected = target
            .protocol("run", &[json!("describe")], json!({}))
            .json()["digests"]
            .take();
        let bound = json!({ "expected_digests": expected });
        target
            .protocol("run", &[json!("describe")], bound.clone())
            .json();
        arguments(&target);
        let script = fs::read_to_string(target.root.join(PROTOCOL)).unwrap();
        let replaced = "# replaced after the identity check\n";
        target.write(STATE, replaced);
        let (class, _, evidence) = target
            .protocol("run", &[json!("describe")], bound)
            .refusal();
        assert_eq!(class, "WorkflowReleaseChangedError");
        assert_eq!(evidence["changed_scripts"], json!([STATE]));
        nothing_ran(&target);
        // Without expected digests the identity is derived again, of a release that is recorded so.
        target.install(&[(PROTOCOL, &script), (STATE, replaced)]);
        let now = target
            .protocol("run", &[json!("describe")], json!({}))
            .json()["digests"]
            .take();
        assert_ne!(now[STATE], expected[STATE]);
        assert_eq!(now[PROTOCOL], expected[PROTOCOL]);
    }

    #[test]
    fn the_command_line_names_the_major_and_the_repository() {
        let target = answering(&refusal("next-action", "refused"), 3);
        let args = [json!("next-action"), json!(["--work-item", "wi"])];
        target.protocol("run", &args, json!({})).json();
        assert_eq!(
            arguments(&target),
            json!(["next-action", "--work-item", "wi"])
        );
    }
}

mod native_executable_script_set {
    use super::*;

    fn native(body: &str, recorded: Json) -> Target {
        let script = format!(
            "import os\nif os.environ.get('{HANDOFF}'): assert open(os.environ['{HANDOFF}']).read() == {}\n{}",
            json!(BODY),
            printing(&envelope("describe", describe()).to_string(), "", 0)
        );
        let target = target_with(&script);
        target.write(NATIVE, body);
        let mut managed = json!({ NATIVE: recorded });
        managed[PROTOCOL] = json!({"sha256": target.digest(PROTOCOL)});
        target.record(&json!({ "managed": managed }));
        target
    }

    #[test]
    fn the_variable_name_and_key_are_the_runners() {
        assert_eq!(
            (workflow_contract::NATIVE_EXECUTABLE_KEY, NATIVE),
            (NATIVE_EXECUTABLE_KEY, NATIVE)
        );
        assert_eq!(workflow_contract::PRIVATE_EXECUTABLE_VAR, HANDOFF);
    }

    #[test]
    fn a_matching_executable_is_in_sources_and_digests() {
        let digest = sha256_hex(BODY.as_bytes());
        let target = native(BODY, json!({ "sha256": digest }));
        let digests = target
            .protocol("run", &[json!("describe")], json!({}))
            .json()["digests"]
            .take();
        assert_eq!(digests[NATIVE], digest);
    }

    #[test]
    fn a_record_digest_that_differs_is_refused_naming_key_and_both_digests() {
        let target = native("edited", json!({"sha256": sha256_hex(BODY.as_bytes())}));
        for operation in ["describe", "identity"] {
            let (_, message, evidence) = target.protocol(operation, &[], json!({})).refusal();
            let ending = "nothing was run. If the file is the release's own, the record is wrong: \
                          `workflow-manager --release-version VERSION update TARGET` with the installed \
                          release writes it again, and refuses when a file was edited";
            assert!(message.ends_with(ending), "{message}");
            assert_eq!(
                evidence,
                json!({"reason": "protocol_script_modified", "path": NATIVE,
                "recorded_sha256": sha256_hex(BODY.as_bytes()), "observed_sha256": sha256_hex(b"edited")})
            );
        }
        nothing_ran(&target);
        // The readers that run nothing give the digest of the file.
        let digests = target.protocol("managed_digests", &[], json!({})).json();
        assert_eq!(digests[NATIVE], sha256_hex(b"edited"));
    }

    #[test]
    fn a_python_file_that_differs_from_the_record_does_not_run() {
        let target = answering(&envelope("describe", describe()), 0);
        let recorded = target.digest(STATE);
        target.write(STATE, "STATE = 2\n");
        let observed = sha256_hex(b"STATE = 2\n");
        let recorder = json!(["check", target.text(), "plan", "demo"]);
        for answer in [
            target.protocol("describe", &[], json!({})),
            target.protocol("identity", &[], json!({})),
            target.call("review_recorder.call", recorder, json!({})),
        ] {
            let (class, _, evidence) = answer.refusal();
            assert_eq!(class, "WorkflowProtocolFailedError");
            assert_eq!(
                evidence,
                json!({"reason": "protocol_script_modified", "path": STATE,
                "recorded_sha256": recorded, "observed_sha256": observed})
            );
        }
        nothing_ran(&target);
        // The readers that run nothing give the digest of the file.
        let digests = target.protocol("managed_digests", &[], json!({})).json();
        assert_eq!(digests[STATE], observed);
    }

    #[test]
    fn a_missing_malformed_or_non_hex_record_digest_is_invalid() {
        let digest = sha256_hex(BODY.as_bytes());
        for recorded in [
            json!({}),
            json!({"sha256": null}),
            json!({"sha256": digest.to_uppercase()}),
            json!({"sha256": format!("{digest}\n")}),
            json!({"sha256": "g".repeat(64)}),
            json!([]),
        ] {
            let target = native(BODY, recorded);
            let answer = target.protocol("describe", &[], json!({}));
            assert_eq!(answer.reason(), "protocol_executable_record_invalid");
            nothing_ran(&target);
            assert_eq!(
                target.protocol("managed_digests", &[], json!({})).json()[NATIVE],
                digest
            );
        }
    }

    #[test]
    fn an_unreadable_file_and_a_read_error_keep_the_modified_refusal() {
        let target = native(BODY, json!({"sha256": sha256_hex(BODY.as_bytes())}));
        let path = target.root.join(NATIVE);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_ok() {
            eprintln!("SKIP: this user reads every file");
            return;
        }
        assert_eq!(
            target.protocol("describe", &[], json!({})).reason(),
            "protocol_script_modified"
        );
        assert_eq!(
            target.protocol("managed_digests", &[], json!({})).json(),
            json!(null)
        );
    }

    #[test]
    fn a_target_with_a_record_describes_itself() {
        let target = answering(&envelope("describe", describe()), 0);
        let digest = sha256_hex(&fs::read(target.root.join(PROTOCOL)).unwrap());
        target.record(&json!({"managed": {PROTOCOL: {"sha256": digest}}}));
        target.protocol("describe", &[], json!({})).json();
    }

    #[test]
    fn run_refuses_a_coherent_change_of_record_and_bytes_and_a_removed_executable() {
        let target = native(BODY, json!({"sha256": sha256_hex(BODY.as_bytes())}));
        let digests = target.protocol("run", &[json!("describe")], json!({}));
        let bound = json!({"expected_digests": digests.json()["digests"]});
        let script = fs::read_to_string(target.root.join(PROTOCOL)).unwrap();
        fs::remove_file(target.dir.join(MARK)).unwrap();
        for files in [
            vec![(PROTOCOL, script.as_str()), (NATIVE, "swapped")],
            vec![(PROTOCOL, script.as_str())],
        ] {
            target.install(&files);
            let answer = target.protocol("run", &[json!("describe")], bound.clone());
            let (class, _, evidence) = answer.refusal();
            assert_eq!(class, "WorkflowReleaseChangedError");
            assert_eq!(evidence["changed_scripts"], json!([NATIVE]));
            nothing_ran(&target);
        }
    }

    #[test]
    fn a_child_run_by_protocol_run_sees_the_handoff_only_for_a_native_release() {
        let show = format!("import os\nprint(os.environ.get('{HANDOFF}'))");
        let mut target = target_with(&show);
        target.set(HANDOFF, "/inherited");
        let shown = |target: &Target| {
            let (_, _, evidence) = target.protocol("describe", &[], json!({})).refusal();
            evidence["stdout_tail"].as_str().unwrap().to_owned()
        };
        assert_eq!(shown(&target), "None\n");
        target.install(&[(PROTOCOL, &show), (NATIVE, BODY)]);
        let named = shown(&target);
        assert!(
            named.starts_with(target.tmp().to_str().unwrap())
                && named.ends_with("/scripts/workflow\n")
        );
    }
}

mod envelope_handling {
    use super::*;

    fn run(document: &Json, exit: i32) -> Answer {
        let operation = document["operation"].as_str().unwrap_or("describe");
        answering(document, exit).protocol("run", &[json!(operation)], json!({}))
    }

    #[test]
    fn an_ok_answer_and_a_refusal_are_both_envelopes() {
        let answer = run(&envelope("describe", describe()), 0).json();
        assert_eq!(
            (&answer["ok"], &answer["error"]),
            (&json!(true), &json!(null))
        );
        let answer = run(&refusal("next-action", "unknown_work_item"), 3).json();
        assert_eq!(
            (&answer["ok"], &answer["result"]),
            (&json!(false), &json!(null))
        );
        assert_eq!(answer["error"]["code"], "unknown_work_item");
    }

    #[test]
    fn exit_status_and_ok_must_agree() {
        assert!(
            invalid(&run(&envelope("describe", describe()), 3)).contains("disagrees with ok=True")
        );
        assert!(
            invalid(&run(&refusal("describe", "refused"), 0)).contains("disagrees with ok=False")
        );
    }

    #[test]
    fn each_error_code_has_its_own_exit_status() {
        for (code, exit, fits) in [
            ("invalid_request", 2, true),
            ("invalid_request", 3, false),
            ("internal_error", 1, true),
            ("internal_error", 3, false),
            ("state_invalid", 3, true),
            ("state_invalid", 1, false),
            ("brand_new", 1, true),
            ("brand_new", 2, true),
            ("brand_new", 9, false),
        ] {
            let answer = run(&refusal("describe", code), exit);
            if fits {
                assert_eq!(answer.json()["error"]["code"], code);
            } else {
                assert!(invalid(&answer).contains("does not belong to error code"));
            }
        }
    }

    #[test]
    fn two_documents_or_none_or_garbage_are_no_document() {
        for out in [
            "",
            " \n",
            "{} {}",
            "garbage",
            "{",
            "[1",
            "{\"a\": \"\u{1}\"}",
        ] {
            let target = target_with(&printing(out, "", 0));
            assert_eq!(
                target.protocol("describe", &[], json!({})).reason(),
                "protocol_no_document",
                "{out:?}"
            );
        }
    }

    #[test]
    fn output_that_is_too_long_is_no_document_and_only_its_tail_is_kept() {
        let target = target_with("print('[' * 30_000_000)");
        let (_, message, evidence) = target.protocol("describe", &[], json!({})).refusal();
        assert_eq!(evidence["reason"], "protocol_no_document");
        assert_eq!(evidence["stdout_tail"].as_str().unwrap().len(), 4000);
        assert!(message.len() < 1000);
    }

    #[test]
    fn verify_warnings_are_the_warn_checks_in_order_and_an_unknown_status_is_an_advisory() {
        let checks = ["pass", "warn", "later", "fail", "skip", "warn"]
            .iter()
            .enumerate();
        let checks = checks.map(|(i, status)| Check {
            id: i.to_string(),
            status: (*status).to_owned(),
            detail: String::new(),
        });
        let verify = Verify {
            healthy: true,
            checks: checks.collect(),
        };
        let ids = |checks: Vec<&Check>| checks.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(verify.warnings()), ["1", "5"]);
        assert_eq!(ids(verify.advisories()), ["1", "2", "5"]);
    }

    #[test]
    fn the_operation_must_be_the_one_asked() {
        let target = answering(
            &envelope("verify", json!({"healthy": true, "checks": []})),
            0,
        );
        let problem = invalid(&target.protocol("run", &[json!("describe")], json!({})));
        assert_eq!(problem, "the envelope answers 'verify', not 'describe'");
    }

    #[test]
    fn a_result_that_fails_the_schema_is_invalid() {
        let mut document = envelope("describe", describe());
        document["result"]["workflow_release"] = json!(5);
        invalid(&run(&document, 0));
        document["result"] = json!([]);
        invalid(&run(&document, 0));
    }

    #[test]
    fn a_refusal_without_error_is_invalid() {
        let mut document = refusal("describe", "refused");
        document.as_object_mut().unwrap().remove("error");
        invalid(&run(&document, 3));
    }

    #[test]
    fn protocol_major_two_and_an_unsupported_protocol_answer_are_unsupported() {
        let mut document = envelope("describe", describe());
        document["protocol"]["version"] = json!("2.0");
        for answer in [
            run(&document, 0),
            run(&refusal("describe", "unsupported_protocol"), 3),
        ] {
            let (class, _, evidence) = answer.refusal();
            assert_eq!(class, "WorkflowProtocolUnsupportedError");
            assert_eq!(evidence["reason"], "protocol_unsupported");
        }
    }

    #[test]
    fn a_minor_extension_is_accepted_end_to_end() {
        let mut document = envelope("describe", describe());
        document["protocol"]["version"] = json!("1.9");
        document["new"] = json!(1);
        document["result"]["new"] = json!({"x": 1.5});
        assert_eq!(run(&document, 0).json()["protocol_version"], "1.9");
    }

    #[test]
    fn a_missing_imported_module_is_named_from_the_last_stderr_line() {
        let target = target_with("import workflow_gone");
        let (_, message, evidence) = target.protocol("describe", &[], json!({})).refusal();
        assert_eq!(evidence["missing_module"], "workflow_gone");
        assert!(message.contains("could not start"), "{message}");
    }

    #[test]
    fn any_other_start_failure_is_the_bare_failure_plus_the_stderr_tail() {
        let target = target_with(&printing("", "one\ntwo\n", 1));
        let (_, message, evidence) = target.protocol("describe", &[], json!({})).refusal();
        assert_eq!(
            message,
            "protocol describe exited 1 and printed no JSON document; stderr: one\ntwo"
        );
        assert_eq!(evidence.get("missing_module"), None);
    }
}

mod typed_operations {
    use super::*;

    #[test]
    fn a_refusal_raises_a_refused_error_carrying_the_code() {
        let target = answering(&refusal("next-action", "stale_decision"), 3);
        let (class, _, evidence) = target.protocol("next_action", &[], json!({})).refusal();
        assert_eq!(class, "WorkflowProtocolRefusedError");
        assert_eq!(evidence["refusal"]["code"], "stale_decision");
        assert_eq!(arguments(&target), json!(["next-action"]));
    }

    #[test]
    fn next_action_and_reconcile_pass_their_arguments() {
        let target = answering(&refusal("next-action", "refused"), 3);
        target
            .protocol(
                "next_action",
                &[json!("demo")],
                json!({"expect_state_identity": "s"}),
            )
            .refusal();
        assert_eq!(
            arguments(&target),
            json!([
                "next-action",
                "--work-item",
                "demo",
                "--expect-state-identity",
                "s"
            ])
        );
        target
            .protocol("reconcile", &[json!("/d.json"), json!("demo")], json!({}))
            .refusal();
        assert_eq!(
            arguments(&target),
            json!(["reconcile", "--decision", "/d.json", "--work-item", "demo"])
        );
    }
}

mod record_external_result {
    use super::*;

    const VERDICT: &str = "plan_review_verdict";

    fn record(target: &Target, kind: &str, options: Json) -> Answer {
        target.protocol(
            "record_external_result",
            &[json!("demo"), json!(kind), json!("/in.txt")],
            options,
        )
    }

    fn answered(mut result: Json) -> Target {
        result["basis"] = basis();
        answering(&envelope("record-external-result", result), 0)
    }

    #[test]
    fn an_ingested_verdict_is_a_typed_result_and_the_argv_is_exact() {
        let target =
            answered(json!({"stage": "plan", "verdict": "APPROVE", "round": 2, "bundle_id": null}));
        let result = record(&target, VERDICT, json!({"run_ref": "r1"})).json();
        assert_eq!(
            (&result["outcome"], &result["verdict"]),
            (&json!("recorded"), &json!("APPROVE"))
        );
        assert_eq!(
            (&result["round"], &result["bundle_id"]),
            (&json!(2), &json!(null))
        );
        assert_eq!(
            arguments(&target),
            json!([
                "record-external-result",
                "--work-item",
                "demo",
                "--kind",
                VERDICT,
                "--input",
                "/in.txt",
                "--run-ref",
                "r1"
            ])
        );
        record(&target, VERDICT, json!({})).json();
        assert_eq!(arguments(&target).as_array().unwrap().len(), 7);
    }

    #[test]
    fn not_applicable_and_refused_are_answers_not_faults() {
        for (code, exit, is_answer) in [
            ("not_applicable", 3, true),
            ("refused", 3, true),
            ("state_invalid", 3, false),
            ("invalid_request", 2, false),
        ] {
            let answer = record(
                &answering(&refusal("record-external-result", code), exit),
                VERDICT,
                json!({}),
            );
            if is_answer {
                assert_eq!(answer.json()["outcome"], code);
            } else {
                assert_eq!(answer.refusal().0, "WorkflowProtocolRefusedError");
            }
        }
    }

    #[test]
    fn an_unlisted_verdict_is_shown_and_an_unlisted_stage_ends_naming_it() {
        let target = answered(json!({"stage": "plan", "verdict": "MAYBE"}));
        assert_eq!(
            record(&target, VERDICT, json!({})).json()["verdict"],
            "MAYBE"
        );
        let target = answered(json!({"stage": "brand_new", "verdict": "APPROVE"}));
        let (_, _, evidence) = record(&target, VERDICT, json!({})).refusal();
        assert_eq!(
            (&evidence["reason"], &evidence["value"]),
            (&json!("workflow_unknown_value"), &json!("brand_new"))
        );
    }

    #[test]
    fn a_result_of_another_kind_is_refused_as_malformed() {
        let verdict = json!({"stage": "plan", "verdict": "APPROVE"});
        let report = json!({"stage": "pr_review", "slot": "pr_reported", "fact_id": "f"});
        let functional = json!({"stage": "functional", "flow_id": "fl", "identity": "i"});
        let kinds = [
            (VERDICT, &verdict),
            ("pr_review_result", &report),
            ("functional_evidence", &functional),
        ];
        for (kind, _) in kinds {
            for (own, result) in kinds {
                let answer = record(&answered(result.clone()), kind, json!({}));
                if kind == own {
                    assert_eq!(answer.json()["stage"], result["stage"]);
                } else {
                    assert_eq!(answer.reason(), "workflow_unknown_value");
                }
            }
        }
    }

    #[test]
    fn only_the_known_kinds_are_accepted() {
        let target = answered(json!({"stage": "plan"}));
        let answer = record(&target, "acceptance", json!({}));
        assert_eq!(answer.tag, "#exception");
        assert!(
            answer
                .text
                .starts_with("ValueError: record_external_result handles ("),
            "{}",
            answer.text
        );
        nothing_ran(&target);
    }
}

/// The frozen Workflow, run through the client.
#[test]
fn real_scripts() {
    let Some(scripts) = frozen::scripts() else {
        return;
    };
    let target = Target::new();
    let mut files: Vec<(String, String)> = Vec::new();
    for entry in fs::read_dir(scripts).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if name.ends_with(".py") {
            files.push((format!("scripts/{name}"), fs::read_to_string(path).unwrap()));
        }
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    target.install(&files);
    target.write("docs/ai-workflow/WORKFLOW_CONFIG.json",
                 r#"{"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]}"#);
    target.write(
        "docs/ai-workflow/WORKFLOW_STATE.json",
        r#"{"schema_version": 1, "active_work_item_id": null, "work_items": {}}"#,
    );
    target.commit("seed");
    let seed = "import json, sys
from pathlib import Path
sys.path.insert(0, 'scripts')
import workflow_state as ws
root, at = Path.cwd(), 'docs/ai-workflow/'
config = json.loads((root / at / 'WORKFLOW_CONFIG.json').read_text())
ws.state_transaction(root, lambda state: ws.route_work_item(
    state, config, work_item_id='demo', work_item_type='product', work_item_kind='product',
    plan_path=at + 'demo-PLAN.md', registry_path=at + 'registry/demo-registry.json', plan_revision=1,
    now='2026-01-01T00:00:00Z', mapping_path=at + 'requirements/demo-mapping.json',
    base_commit=sys.argv[1], repo_root=root))";
    let head = target.git(&["rev-parse", "HEAD"]);
    let seeded = target
        .command("python3")
        .args(["-B", "-c", seed, head.trim()])
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let before = target.git(&["status", "--porcelain", "--ignored"]);

    let described = target.protocol("describe", &[], json!({})).json();
    assert_eq!(described["supported_protocol_majors"], json!([1]));
    let identity = target.protocol("identity", &[], json!({})).json();
    assert_eq!(identity["release"], described["workflow_release"]);
    let verified = target
        .protocol(
            "verify",
            &[],
            json!({"expected_digests": identity["digests"]}),
        )
        .json();
    assert!(verified["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|check| check["id"] == "protocol_ready"));

    let decision = target
        .protocol("next_action", &[json!("demo")], json!({}))
        .json();
    assert_eq!(decision["action"]["id"], "plan.author");
    let known = json!({"expect_state_identity": decision["basis"]["state_identity"]});
    assert_eq!(
        target
            .protocol("next_action", &[json!("demo")], known)
            .json()["raw"],
        decision["raw"]
    );
    let code = |answer: Answer| answer.refusal().2["refusal"]["code"].take();
    let stale = json!({"expect_state_identity": "0".repeat(64)});
    assert_eq!(
        code(target.protocol("next_action", &[json!("demo")], stale)),
        "stale_decision"
    );
    assert_eq!(
        code(target.protocol("next_action", &[json!("nope")], json!({}))),
        "unknown_work_item"
    );
    assert_eq!(
        target.git(&["status", "--porcelain", "--ignored"]),
        before,
        "the target was written"
    );

    // A module that the record does not list is not in the private copy.
    let few: Vec<(&str, &str)> = files
        .iter()
        .filter(|(path, _)| *path != STATE)
        .copied()
        .collect();
    target.install(&few);
    let (_, _, evidence) = target.protocol("describe", &[], json!({})).refusal();
    assert_eq!(evidence["missing_module"], "workflow_state");
}

mod isolation {
    use super::*;

    #[test]
    fn a_hook_the_runs_git_would_fire_is_refused_before_anything_runs() {
        let target = answering(&envelope("describe", describe()), 0);
        target.executable(".git/hooks/post-index-change", "true");
        assert_eq!(
            target.protocol("describe", &[], json!({})).reason(),
            "protocol_git_not_isolated"
        );
        nothing_ran(&target);
    }

    #[test]
    fn a_planted_module_and_an_environment_python_path_are_ignored() {
        let mut target = answering(&envelope("describe", describe()), 0);
        for folder in ["scripts", "plant"] {
            target.write(format!("{folder}/json.py"), "raise SystemExit('planted')");
        }
        target.set("PYTHONPATH", target.root.join("plant").to_str().unwrap());
        assert_eq!(
            target.protocol("describe", &[], json!({})).json()["workflow_release"],
            "2.12.0"
        );
    }

    #[test]
    fn a_timeout_is_a_failure() {
        let target = target_with("import time\ntime.sleep(60)");
        let (class, _, evidence) = target
            .protocol("describe", &[], json!({"timeout": 2}))
            .refusal();
        assert_eq!(
            (class.as_str(), &evidence["reason"]),
            ("WorkflowProtocolFailedError", &json!("protocol_timeout"))
        );
    }

    #[test]
    fn a_ctrl_c_is_not_a_refusal_of_the_protocol() {
        let target = answering(&envelope("describe", describe()), 0);
        assert!(target
            .protocol("describe", &[], json!({"interrupt_at": [3]}))
            .is_interrupted());
        nothing_ran(&target);
    }
}
