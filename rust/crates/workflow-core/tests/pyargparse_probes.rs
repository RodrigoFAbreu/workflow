//! Slice 5g-3a: `workflow_core::pyargparse` against the probe set recorded from live CPython
//! 3.14 (`tests/data/pyargparse_probes.json`, written by `rust/codegen/gen_pyargparse_probes.py`
//! from the REAL parser objects of `scripts/workflow_state.py` and `scripts/workflow_protocol.py`
//! plus synthetic parsers). Every probe compares byte for byte: the namespace and extras, or
//! stdout, stderr and the exit status, or the message the `error()` override raises; a colour
//! probe (`"colour": true`, recorded under `PYTHON_COLORS=1`) builds its parser with
//! `.colorize(true)`. The `textwrap` and `can_colorize` probes check the two helpers on their own.
//!
//! `probe_set_is_the_generated_one` regenerates the file and compares it with the committed
//! one; it skips with a message without CPython 3.14 (a failure when CI is "true"). The
//! generator reads the frozen `scripts/` (the parity oracle, `tests/frozen/mod.rs`).

mod frozen;

use std::path::PathBuf;
use std::process::Command;

use serde_json::{json, Value};
use workflow_core::pyargparse::{
    self, textwrap, Arg, ArgValue, ArgumentParser, FormatEnv, ParseError, ValueType,
};
use workflow_core::pyfmt::conv::py_int_from_str;
use workflow_core::pyfmt::{py_path_str, py_repr_str};

fn data() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/pyargparse_probes.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// The checks of the generator's `percent`, `word` and `pair`.
fn percent(text: &str) -> Result<(), String> {
    let Ok(n) = py_int_from_str(text) else {
        return Err(format!("invalid percentage: {}", py_repr_str(text)));
    };
    let sign = if n.neg { "-" } else { "" };
    match n.digits.parse::<i64>() {
        Ok(1..=100) if !n.neg => Ok(()),
        _ => Err(format!("must be from 1 to 100, not {sign}{}", n.digits)),
    }
}

fn word(text: &str) -> Result<(), String> {
    if text.is_empty() || text.starts_with('-') {
        return Err(format!("{} is not a word", py_repr_str(text)));
    }
    Ok(())
}

fn pair(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !value.is_empty() => Ok((name.into(), value.into())),
        _ => Err(format!("expected NAME=VALUE, not {}", py_repr_str(text))),
    }
}

fn add_arguments(p: &mut ArgumentParser, spec: &Value) {
    let groups: Vec<_> = spec["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| p.add_mutually_exclusive_group(g["required"].as_bool().unwrap()))
        .collect();
    for a in spec["arguments"].as_array().unwrap() {
        let strings: Vec<&str> = a["option_strings"]
            .as_array()
            .unwrap()
            .iter()
            .map(s)
            .collect();
        let mut arg = if strings.is_empty() && a["nargs"].is_null() {
            Arg::positional(s(&a["dest"]))
        } else if strings.is_empty() {
            Arg::optional_positional(s(&a["dest"]))
        } else {
            Arg::new(strings)
        };
        if a["kind"] == "version" {
            let text = s(&a["version"]).to_string();
            arg = arg.version(move || text.clone());
        }
        if a["kind"] == "store_true" {
            arg = arg.store_true();
        }
        if a["kind"] == "assignments" {
            arg = arg.assignments(pair, |name| format!("{} is given twice", py_repr_str(name)));
        }
        if let Some(dest) = a["explicit_dest"].as_str() {
            arg = arg.dest(dest);
        }
        if a["suppressed"] == true {
            arg = arg.suppress_default();
        }
        if let Some(n) = a["nargs"].as_u64() {
            arg = arg.nargs(n as usize);
        }
        if let Some(m) = a["metavar"].as_array() {
            arg = arg.metavars(m.iter().map(s));
        }
        if let Some(c) = a["choices"].as_array() {
            arg = arg.choices(c.iter().map(s));
        }
        if let Some(d) = a["default"].as_str() {
            arg = arg.default(d);
        }
        arg = match s(&a["type"]) {
            "percent" => arg.check(percent),
            "word" => arg.check(word),
            _ => arg,
        };
        arg = arg.value_type(match s(&a["type"]) {
            "str" | "word" | "pair" => ValueType::Str,
            "percent" => ValueType::Int,
            "int" => ValueType::Int,
            "path" => ValueType::Path,
            other => panic!("type {other}"),
        });
        if let Some(m) = a["metavar"].as_str() {
            arg = arg.metavar(m);
        }
        if let Some(h) = a["help"].as_str() {
            arg = arg.help(h);
        }
        match a["group"].as_u64() {
            Some(g) => {
                p.add_group_argument(groups[g as usize], arg);
            }
            None => {
                p.add_argument(arg.required(a["required"].as_bool().unwrap()));
            }
        }
    }
    if let Some(sub) = spec["subparsers"].as_object() {
        p.add_subparsers(s(&sub["dest"]), sub["required"].as_bool().unwrap());
        if let Some(metavar) = sub.get("metavar") {
            p.set_subparsers_metavar(s(metavar));
        }
        for pair in sub["parsers"].as_array().unwrap() {
            // A child has its parent's mode and help action, as `add_parser` gives it.
            let child_spec = &pair[1];
            assert_eq!(child_spec["mode"], spec["mode"]);
            assert_eq!(child_spec["add_help"], spec["add_help"]);
            assert_eq!(child_spec["allow_abbrev"], true);
            assert!(child_spec.get("raw").is_none());
            let child = p.add_parser(s(&pair[0]));
            if let Some(text) = child_spec["description"].as_str() {
                child.set_description(text);
            }
            if let Some(text) = child_spec["epilog"].as_str() {
                child.set_epilog(text);
            }
            if let Some(text) = child_spec["summary"].as_str() {
                child.set_summary(text);
            }
            add_arguments(child, child_spec);
        }
    }
}

fn build(spec: &Value, prog: &str) -> ArgumentParser {
    let mut p = ArgumentParser::new(prog)
        .add_help(spec["add_help"].as_bool().unwrap())
        .allow_abbrev(spec["allow_abbrev"].as_bool().unwrap());
    if spec["mode"] == "raise" {
        p = p.raise_on_error();
    }
    if let Some(d) = spec["description"].as_str() {
        p = p.description(d);
    }
    if let Some(e) = spec["epilog"].as_str() {
        p = p.epilog(e);
    }
    if spec["raw"] == true {
        p = p.raw_description();
    }
    add_arguments(&mut p, spec);
    p
}

fn enc(v: Option<&ArgValue>) -> Value {
    match v {
        None => Value::Null,
        Some(ArgValue::Str(t)) => json!({ "str": t }),
        Some(ArgValue::Int(n)) => {
            json!({ "int": format!("{}{}", if n.neg { "-" } else { "" }, n.digits) })
        }
        Some(ArgValue::Path(raw)) => json!({ "path": py_path_str(raw) }),
        Some(ArgValue::Map(items)) => json!({ "map": items }),
        Some(ArgValue::Bool(b)) => json!({ "bool": b }),
        Some(ArgValue::List(items)) => {
            json!({ "list": items.iter().map(|x| enc(Some(x))).collect::<Vec<_>>() })
        }
    }
}

fn namespace(ns: &pyargparse::Namespace) -> Value {
    Value::Array(
        ns.items()
            .iter()
            .map(|(k, v)| json!([k, enc(v.as_ref())]))
            .collect(),
    )
}

fn error(e: ParseError) -> Value {
    match e {
        ParseError::Raised(m) => json!({ "raised": m }),
        ParseError::Exit {
            status,
            stdout,
            stderr,
        } => json!({ "exit": status, "stdout": stdout, "stderr": stderr }),
    }
}

/// The outcome of one probe in the fixture's shape.
pub fn outcome(p: &ArgumentParser, call: &str, argv: &[String], env: &FormatEnv) -> Value {
    if call == "known" {
        match p.parse_known_args(argv, env) {
            Ok((ns, extras)) => json!({ "namespace": namespace(&ns), "extras": extras }),
            Err(e) => error(e),
        }
    } else {
        match p.parse_args(argv, env) {
            Ok(ns) => json!({ "namespace": namespace(&ns) }),
            Err(e) => error(e),
        }
    }
}

#[test]
fn every_probe_matches_cpython() {
    let d = data();
    let specs = d["parsers"].as_object().unwrap();
    let mut failures = Vec::new();
    let probes = d["probes"].as_array().unwrap();
    for (n, probe) in probes.iter().enumerate() {
        let spec = &specs[s(&probe["parser"])];
        let prog = probe["prog"].as_str().unwrap_or_else(|| s(&spec["prog"]));
        let parser = build(spec, prog).colorize(probe["colour"] == true);
        let argv: Vec<String> = probe["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| s(a).to_string())
            .collect();
        let env = FormatEnv {
            columns: probe["columns"].as_str().map(String::from),
        };
        if s(&probe["parser"]) == "protocol" {
            let hint = pyargparse::operation_hint(&argv, &parser);
            if hint != probe["hint"].as_str() {
                failures.push(format!(
                    "probe {n}: operation_hint({argv:?}) = {hint:?}, want {}",
                    probe["hint"]
                ));
            }
        }
        let got = outcome(&parser, s(&probe["call"]), &argv, &env);
        if got != probe["outcome"] {
            failures.push(format!(
                "probe {n} {}: {argv:?} columns {:?} prog {prog:?} colour {}\n  want {}\n  got  {}",
                probe["parser"], env.columns, probe["colour"], probe["outcome"], got
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} probes differ:\n{}",
        failures.len(),
        probes.len(),
        failures[..failures.len().min(5)].join("\n")
    );
    assert!(probes.len() > 5000);
}

#[test]
fn textwrap_matches_cpython() {
    let d = data();
    let cases = d["textwrap"].as_array().unwrap();
    for case in cases {
        let indent = s(&case["indent"]);
        let got = textwrap::wrap(
            s(&case["text"]),
            case["width"].as_i64().unwrap(),
            indent,
            indent,
        );
        let want: Vec<&str> = case["lines"].as_array().unwrap().iter().map(s).collect();
        assert_eq!(got, want, "{case}");
    }
    assert!(cases.len() > 500);
}

#[test]
fn would_colorize_matches_cpython() {
    let d = data();
    let cases = d["colorize"].as_array().unwrap();
    for case in cases {
        let env = case["env"].as_object().unwrap();
        let get = |k: &str| env.get(k).map(|v| s(v).to_string());
        assert_eq!(
            pyargparse::would_colorize(&get, case["tty"].as_bool().unwrap()),
            case["colorize"].as_bool().unwrap(),
            "{case}"
        );
    }
    assert_eq!(cases.len(), 480);
}

#[test]
fn operation_hint_is_the_first_subcommand_token() {
    let d = data();
    let p = build(&d["parsers"]["protocol"], "workflow_protocol.py");
    // Python's `list(OPERATIONS)` equals its subparser names (asserted by the generator).
    let ops: Vec<&str> = d["operations"].as_array().unwrap().iter().map(s).collect();
    assert_eq!(p.subcommand_names(), ops);
    let argv = |v: &[&str]| v.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let a = argv(&["--repo-root", "describe", "verify", "--bogus"]);
    assert_eq!(pyargparse::operation_hint(&a, &p), Some("describe"));
    assert_eq!(pyargparse::operation_hint(&argv(&["-h", "x"]), &p), None);
}

fn python_314() -> bool {
    let want = s(&data()["python"]).to_string();
    Command::new("python3")
        .args(["-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == want)
        .unwrap_or(false)
}

#[test]
fn probe_set_is_the_generated_one() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let frozen = if python_314() {
        frozen::scripts()
    } else {
        None
    };
    if !frozen.is_some_and(|scripts| scripts.join("workflow_state.py").exists()) {
        assert!(
            std::env::var("CI").as_deref() != Ok("true"),
            "CI is true but python3 3.14 or the frozen scripts/ is missing"
        );
        eprintln!(
            "SKIP: python3 is not the fixture's exact version or the frozen scripts/ is absent"
        );
        return;
    }
    let out = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONHASHSEED", "0")
        .arg(repo.join("rust/codegen/gen_pyargparse_probes.py"))
        .arg("--print")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let committed = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/pyargparse_probes.json"),
    )
    .unwrap();
    assert!(
        out.stdout == committed,
        "pyargparse_probes.json is stale: rerun gen_pyargparse_probes.py --write"
    );
}
