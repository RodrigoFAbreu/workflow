//! Port slice P1: `src/protocol_catalogue.rs` against the frozen Python
//! (`scripts/workflow_protocol.py`, imported live by the generator). Skipped with a message when
//! the Python source or `python3` is absent.
//!
//! Three checks: the committed file is what the generator prints; the generator's own
//! `--verify` (sizes, `covers`, `AUTOMATIC_EMISSIONS` recomputed, the committed file against the
//! live module) passes; and the COMPILED tables equal `--json`, which reads the module objects
//! directly (a path independent of the emitter, so an emitter that renders a table wrongly fails
//! here).

mod frozen;

use std::path::PathBuf;
use std::process::Command;

use serde_json::{json, Map, Value};
use workflow_core::protocol_catalogue as cat;
use workflow_core::protocol_lookup as lookup;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn generate(arg: &str) -> Option<(bool, Vec<u8>)> {
    let root = repo();
    let scripts = frozen::scripts()?;
    if !scripts.join("workflow_protocol.py").exists() {
        eprintln!(
            "skipped: workflow_protocol.py not found in {}",
            scripts.display()
        );
        return None;
    }
    match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONHASHSEED", "0")
        .arg(root.join("rust/codegen/gen_workflow_protocol_catalogue.py"))
        .arg(arg)
        .output()
    {
        Ok(o) => Some((o.status.success(), o.stdout)),
        Err(e) => {
            eprintln!("skipped: python3 not runnable: {e}");
            None
        }
    }
}

#[test]
fn catalogue_is_the_generated_one() {
    let Some((ok, out)) = generate("--print") else {
        return;
    };
    assert!(ok);
    let committed =
        std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/protocol_catalogue.rs"))
            .unwrap();
    assert!(
        out == committed,
        "protocol_catalogue.rs is stale: rerun gen_workflow_protocol_catalogue.py --write"
    );
}

#[test]
fn generator_verify_passes() {
    let Some((ok, out)) = generate("--verify") else {
        return;
    };
    assert!(ok, "{}", String::from_utf8_lossy(&out));
}

fn opt(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |s| json!(s))
}

/// The compiled tables in the shape of `live_json` of the generator.
fn compiled() -> Value {
    let actions: Map<String, Value> = cat::ACTIONS
        .iter()
        .map(|a| {
            (
                a.id.to_string(),
                json!({
                    "command": opt(a.command), "invocation": opt(a.invocation), "role": a.role,
                    "fresh_session": a.fresh_session, "independent_of": a.independent_of,
                    "user_only": a.user_only,
                }),
            )
        })
        .collect();
    let edges: Map<String, Value> = cat::EDGES
        .iter()
        .map(|e| {
            let list: Vec<Value> = e
                .edges
                .iter()
                .map(|x| json!({"from": opt(x.from), "to": opt(x.to), "versions": x.versions}))
                .collect();
            (
                e.action_id.to_string(),
                json!({"edges": list, "proof": opt(e.proof), "allowed_results": e.allowed_results}),
            )
        })
        .collect();
    let calls: Map<String, Value> = cat::CONDITION_CALLS
        .iter()
        .map(|(row, calls)| {
            let list: Vec<Value> = calls
                .iter()
                .map(|c| json!({"function": c.function, "kind": c.kind, "classes": c.classes}))
                .collect();
            (row.to_string(), Value::Array(list))
        })
        .collect();
    let catalogue: Vec<Value> = cat::CATALOGUE
        .iter()
        .map(|r| {
            let (callable, statics) = match r.remedy {
                cat::Remedy::Callable => (true, Value::Null),
                cat::Remedy::Static(c) => (false, json!(c)),
            };
            let pairs: Vec<Value> = r.pairs.iter().map(|(a, b)| json!([a, b])).collect();
            let by_pair: Vec<Value> = r
                .remedy_by_pair
                .iter()
                .map(|((a, b), c)| json!([[a, b], c]))
                .collect();
            json!({
                "row_id": r.row_id, "no_item": r.no_item, "pairs": pairs,
                "disposition": r.disposition, "action_id": opt(r.action_id),
                "unconditional": r.unconditional, "remedy_callable": callable,
                "remedy_static": statics, "remedy_by_pair": by_pair,
                "refusing_commands": r.refusing_commands,
            })
        })
        .collect();
    let emissions: Vec<Value> = cat::AUTOMATIC_EMISSIONS
        .iter()
        .map(|(a, b, c)| json!([a, b, c]))
        .collect();
    json!({
        "actions": actions,
        "action_ids": cat::ACTION_IDS,
        "external_result_kinds": cat::EXTERNAL_RESULT_KINDS,
        "edges": edges,
        "condition_calls": calls,
        "catalogue": catalogue,
        "row_ids": cat::ROW_IDS,
        "automatic_action_ids": cat::AUTOMATIC_ACTION_IDS,
        "automatic_emissions": emissions,
        "operation_names": cat::OPERATION_NAMES,
        "artifact_kind_names": cat::ARTIFACT_KIND_NAMES,
        "not_applicable_ingest_refusals": cat::NOT_APPLICABLE_INGEST_REFUSALS,
        "callable_remedy_fingerprints": cat::CALLABLE_REMEDY_FINGERPRINTS
            .iter()
            .map(|(row, digest)| json!([row, digest]))
            .collect::<Vec<_>>(),
    })
}

#[test]
fn compiled_tables_equal_the_live_module() {
    let Some((ok, out)) = generate("--json") else {
        return;
    };
    assert!(ok);
    let live: Value = serde_json::from_slice(&out).unwrap();
    let mine = compiled();
    for (key, want) in live.as_object().unwrap() {
        assert_eq!(&mine[key], want, "table {key} differs from the live module");
    }
    assert_eq!(
        mine.as_object().unwrap().len(),
        live.as_object().unwrap().len()
    );
}

/// The hand-written lambdas of rows 5, 6 and 6a give, at every pair the row covers, what the real
/// ones gave when the generator evaluated them.
#[test]
fn callable_remedies_equal_the_evaluated_ones() {
    let mut checked = 0;
    for row in cat::CATALOGUE
        .iter()
        .filter(|r| r.remedy == cat::Remedy::Callable)
    {
        assert_eq!(
            row.remedy_by_pair.len(),
            row.pairs.len(),
            "row {}",
            row.row_id
        );
        for ((phase, version), expected) in row.remedy_by_pair {
            let got = lookup::remedy_commands_for(row, &json!(phase), &json!(version)).unwrap();
            assert_eq!(&got, expected, "row {} at ({phase}, {version})", row.row_id);
            checked += 1;
        }
    }
    assert_eq!(checked, 12 + 27 + 3);
}

/// The hand-written lambdas were written against the Python lambdas the generator fingerprints.
#[test]
fn callable_remedy_pins_equal_the_generated_fingerprints() {
    assert_eq!(
        lookup::CALLABLE_REMEDY_PINS,
        cat::CALLABLE_REMEDY_FINGERPRINTS,
        "a remedy lambda of workflow_protocol.py changed: rewrite its copy in \
         protocol_lookup::callable_remedy, then update CALLABLE_REMEDY_PINS"
    );
    let callable: Vec<&str> = cat::CATALOGUE
        .iter()
        .filter(|r| r.remedy == cat::Remedy::Callable)
        .map(|r| r.row_id)
        .collect();
    let pinned: Vec<&str> = lookup::CALLABLE_REMEDY_PINS.iter().map(|p| p.0).collect();
    assert_eq!(callable, pinned);
}

/// `Row.covers` accepts exactly the generated pairs and rejects every other pair of the phases
/// and versions any row names (both orders), and no static row has an evaluated table.
#[test]
fn covers_accepts_exactly_the_pairs() {
    let mut names: Vec<&str> = cat::CATALOGUE
        .iter()
        .flat_map(|r| r.pairs.iter().flat_map(|(p, v)| [*p, *v]))
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut rejected = 0;
    for row in cat::CATALOGUE {
        for (phase, version) in row.pairs {
            assert!(lookup::row_covers(row, &json!(phase), &json!(version)).unwrap());
        }
        for first in &names {
            for second in &names {
                if row.pairs.contains(&(*first, *second)) {
                    continue;
                }
                assert!(
                    !lookup::row_covers(row, &json!(first), &json!(second)).unwrap(),
                    "row {} covers ({first}, {second})",
                    row.row_id
                );
                rejected += 1;
            }
        }
        if matches!(row.remedy, cat::Remedy::Static(_)) {
            assert!(row.remedy_by_pair.is_empty(), "row {}", row.row_id);
        }
    }
    assert!(rejected > 0);
}
