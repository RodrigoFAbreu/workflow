//! The depth limit at the edge: `MAXSTACK` (6000 rule calls) gives CPython
//! 3.14.10's `MemoryError` at exactly the nesting it does (measured with the
//! reference interpreter at the default 8 MB stack: 5969 unary minuses, 2985
//! `lambda:` or `**`), and the deepest accepted input does not overflow the
//! Rust stack of the parse thread in an unoptimized build.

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
