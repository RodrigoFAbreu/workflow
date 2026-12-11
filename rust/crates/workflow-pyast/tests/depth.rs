//! The depth limit at the edge: `MAXSTACK` (6000 rule calls) gives CPython
//! 3.14.10's `MemoryError` at exactly the nesting it does (measured with the
//! reference interpreter at the default 8 MB stack and at 1 MB: 5969 unary
//! minuses, 5970 `not` or chained `x if y else`, 2985 `lambda:` or `**`, 5966
//! `elif`), and the deepest accepted input does not overflow the Rust stack of
//! the parse thread in an unoptimized build. The tests below also pin the
//! divergence entries DIV-PYAST-CSTACK and DIV-PYAST-AST-DEPTH
//! (rust/parity/defects/pyast.toml).

use workflow_pyast::{parse, Options};

fn outcome(src: String) -> String {
    match parse(&src, "x.py", Options::default()) {
        Ok(_) => "OK".to_owned(),
        Err(f) => format!("{}: {}", f.err.class_name(), f.err),
    }
}

const OVERFLOW: &str = "MemoryError: Parser stack overflowed - Python source too complex to parse";

#[test]
fn maxstack_edges_match_cpython() {
    assert_eq!(outcome(format!("{}1\n", "-".repeat(5968))), "OK");
    assert_eq!(outcome(format!("{}1\n", "-".repeat(5969))), OVERFLOW);
    assert_eq!(outcome(format!("{}x\n", "not ".repeat(5969))), "OK");
    assert_eq!(outcome(format!("{}x\n", "not ".repeat(5970))), OVERFLOW);
    assert_eq!(outcome(format!("{}x\n", "lambda: ".repeat(2984))), "OK");
    assert_eq!(outcome(format!("{}x\n", "lambda: ".repeat(2985))), OVERFLOW);
    assert_eq!(outcome(format!("{}2\n", "2**".repeat(2984))), "OK");
    assert_eq!(outcome(format!("{}2\n", "2**".repeat(2985))), OVERFLOW);
    assert_eq!(outcome(format!("{}z\n", "x if y else ".repeat(5969))), "OK");
    assert_eq!(
        outcome(format!("{}z\n", "x if y else ".repeat(5970))),
        OVERFLOW
    );
    let elifs = |n: usize| format!("if a: pass\n{}", "elif a: pass\n".repeat(n));
    assert_eq!(outcome(elifs(5965)), "OK");
    assert_eq!(outcome(elifs(5966)), OVERFLOW);
}

#[test]
fn long_left_recursive_chains_do_not_recurse() {
    // a + b + ... builds a 20000-deep BinOp chain iteratively; walking and
    // dropping it must not recurse either.
    let src = format!("a{}\n", "+b".repeat(20_000));
    let parsed = parse(&src, "x.py", Options::default()).expect("parses");
    // Module, Expr, 20000 BinOp and Add, 20001 Name and Load: 80004, as CPython counts.
    assert_eq!(parsed.ast.walk(parsed.root).count(), 80_004);
}

#[test]
fn parse_depth_does_not_depend_on_the_callers_stack() {
    // DIV-PYAST-CSTACK: the port stops only at MAXSTACK, whatever the stack of
    // the calling thread (parse runs on a thread of its own).
    let r = std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(|| {
            (
                outcome(format!("{}1\n", "-".repeat(5968))),
                outcome(format!("{}1\n", "-".repeat(5969))),
            )
        })
        .expect("spawn")
        .join()
        .expect("join");
    assert_eq!(r.0, "OK");
    assert_eq!(r.1, OVERFLOW);
}

#[test]
fn deep_ast_is_accepted_where_cpython_overflows() {
    // DIV-PYAST-AST-DEPTH: CPython raises RecursionError for this at 1 MB (from
    // 5694 operands) and, by extrapolation, at the default 8 MB; the port
    // accepts it.
    let src = format!("a{}\n", "+b".repeat(100_000));
    let parsed = parse(&src, "x.py", Options::default()).expect("parses");
    assert_eq!(parsed.ast.walk(parsed.root).count(), 4 + 4 * 100_000);
}

/// The soft stack limit of this process, from /proc/self/limits.
fn soft_stack_limit() -> Option<String> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    let line = limits.lines().find(|l| l.starts_with("Max stack size"))?;
    line.split_whitespace().nth(3).map(str::to_owned)
}

#[test]
fn ci_runs_python_with_at_least_eight_mb_of_stack() {
    // The divergence entries rest on measurements at 8 MB and 1 MB: the harness
    // and CI must run Python with at least 8 MB of stack (the lanes' machines
    // have the Linux default of 8 MB, GitHub's ubuntu runners 16 MB). Checked
    // where it matters, in CI.
    let limit = soft_stack_limit();
    eprintln!("soft stack limit: {limit:?}");
    if std::env::var("CI").as_deref() == Ok("true") {
        let ok = match limit.as_deref() {
            Some("unlimited") => true,
            Some(n) => n.parse::<u64>().is_ok_and(|n| n >= 8 << 20),
            None => false,
        };
        assert!(ok, "the stack limit is {limit:?}, under 8 MB");
    }
}
