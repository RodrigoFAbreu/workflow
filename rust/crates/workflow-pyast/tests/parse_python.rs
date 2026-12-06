//! The Rust `ast.parse` against CPython 3.14.10's over the corpus
//! `tools/oracle.py ast` writes: for every source CPython accepts, the warnings
//! and every node `ast.walk` visits (class, byte location, every non-node field)
//! must be identical; for every source it rejects, the exception (class,
//! message, line, offset, end line, end offset) and the warnings before it.
//! The default run is a bounded seeded sample; `PYAST_FULL=1` adds the full
//! corpus (see `tokenizer_python.rs` for the variables). Skipped without the
//! reference interpreter (and a failure when CI is "true").

mod common;

use common::{
    ast_events, crate_dir, full, parse_cases, reference_python, run_python, skip, with_parse_stack,
};

#[test]
fn parse_matches_cpython() {
    if !reference_python() {
        skip("python3 is not CPython 3.14.10 with Unicode 16.0.0");
        return;
    }
    let seed = std::env::var("PYAST_SEED").unwrap_or_else(|_| "0".to_owned());
    let mut args = vec!["ast".to_owned(), "--seed".to_owned(), seed];
    if full() {
        args.push("--full".to_owned());
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let data = run_python(&crate_dir().join("tools/oracle.py"), &refs);
    let cases = parse_cases(&data);
    assert!(cases.len() > 1000, "corpus too small: {}", cases.len());
    let report = with_parse_stack(move || {
        let (mut accepted, mut rejected, mut reject_diff) = (0, 0, 0);
        let mut failures = Vec::new();
        for case in &cases {
            let src = case.source.clone();
            let werror = case.name.starts_with("werror:");
            let got = match std::panic::catch_unwind(move || ast_events(&src, werror)) {
                Ok(g) => g,
                Err(_) => {
                    failures.push(format!(
                        "PANIC {} source: {:?}",
                        case.name,
                        case.source.chars().take(300).collect::<String>()
                    ));
                    continue;
                }
            };
            let python_rejects = case
                .expected
                .lines()
                .any(|l| l.starts_with("E ") || l.starts_with("X "));
            if python_rejects {
                rejected += 1;
            } else {
                accepted += 1;
            }
            if got != case.expected {
                if python_rejects {
                    reject_diff += 1;
                }
                let (e, g): (Vec<&str>, Vec<&str>) =
                    (case.expected.lines().collect(), got.lines().collect());
                let i = e
                    .iter()
                    .zip(&g)
                    .position(|(a, b)| a != b)
                    .unwrap_or(e.len().min(g.len()));
                failures.push(format!(
                    "MISMATCH {} at event {i}\n  expected: {:?}\n  got:      {:?}\n  source: {:?}",
                    case.name,
                    e.get(i),
                    g.get(i),
                    case.source.chars().take(200).collect::<String>()
                ));
            }
        }
        (accepted, rejected, reject_diff, failures)
    });
    let (accepted, rejected, reject_diff, failures) = report;
    let show: usize = std::env::var("PYAST_SHOW")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    for f in failures.iter().take(show) {
        eprintln!("{f}");
    }
    eprintln!(
        "{accepted} accepted and {rejected} rejected sources; {} differ ({reject_diff} of them rejected)",
        failures.len()
    );
    assert!(failures.is_empty(), "{} sources differ", failures.len());
}
