//! The Rust lexer against CPython 3.14's C tokenizer (`_tokenize.TokenizerIter`,
//! `extra_tokens=False`) over the corpus `tools/oracle.py tokens` writes: tokens,
//! warnings and errors must be identical. The default run is a bounded seeded
//! sample; `PYAST_FULL=1` runs the whole standard library, plus the string
//! constants of CPython's syntax tests when `PYAST_CPYTHON_LIB` names a `Lib`
//! directory and the files under `PYAST_CORPUS_DIRS`, and more mutants
//! (`PYAST_SEED` picks the mutants' seed). Skipped without the reference interpreter (and a
//! failure when CI is "true").

mod common;

use common::{crate_dir, full, hex, parse_cases, reference_python, run_python, skip};
use workflow_pyast::errors::PyErr;
use workflow_pyast::generated::tokens::{ENDMARKER, ERRORTOKEN};
use workflow_pyast::lexer::Lexer;

fn chars(b: &[u8]) -> i64 {
    String::from_utf8_lossy(b).chars().count() as i64
}

/// The character columns `_tokenize.TokenizerIter` reports: from the token's text
/// offsets (the start relative to its own line, the end relative to the start
/// when both are on one line, else to the end line), -1 without text.
fn columns(src: &[u8], line_starts: &[usize], t: &workflow_pyast::lexer::Token) -> (i64, i64) {
    let (Some(s), Some(e)) = (t.start, t.end) else {
        return (-1, -1);
    };
    let begin = src[..s]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let sc = chars(&src[begin..s]);
    let ec = if t.lineno == t.end_lineno {
        sc + chars(&src[s..e.max(s)])
    } else {
        let lb = usize::try_from(t.end_lineno - 1)
            .ok()
            .and_then(|i| line_starts.get(i))
            .copied()
            .unwrap_or(0);
        chars(&src[lb.min(e)..e])
    };
    (sc, ec)
}

/// The oracle's event text for one source, from the Rust lexer.
fn rust_events(source: &str, warnings_as_errors: bool) -> String {
    let mut lx = Lexer::new(source, "<string>");
    lx.warnings_as_errors = warnings_as_errors;
    let src = lx.source().to_vec();
    let mut line_starts = vec![0];
    line_starts.extend(
        src.iter()
            .enumerate()
            .filter(|(_, &b)| b == b'\n')
            .map(|(i, _)| i + 1),
    );
    let mut out = String::new();
    let mut seen = 0;
    loop {
        let t = lx.next_token();
        for w in &lx.warnings[seen..] {
            out += &format!(
                "W {} {} {}\n",
                w.category.name(),
                w.lineno,
                hex(w.message.as_bytes())
            );
        }
        seen = lx.warnings.len();
        if t.kind == ERRORTOKEN {
            match &lx.err {
                Some(PyErr::Syntax(e)) => {
                    let opt = |v: Option<i64>| v.map_or("None".to_owned(), |v| v.to_string());
                    out += &format!(
                        "E {} {} {} {} {} {}\n",
                        e.class.name(),
                        opt(e.lineno),
                        opt(e.offset),
                        opt(e.end_lineno),
                        opt(e.end_offset),
                        hex(e.msg.as_bytes())
                    );
                }
                Some(other) => out += &format!("X {other}\n"),
                None => out += &format!("D {:?} {}\n", lx.done, lx.lineno),
            }
            return out;
        }
        let (sc, ec) = columns(&src, &line_starts, &t);
        out += &format!(
            "T {} {} {} {} {} {}\n",
            t.kind,
            t.lineno,
            sc,
            t.end_lineno,
            ec,
            hex(lx.text(&t))
        );
        if t.kind == ENDMARKER {
            return out;
        }
    }
}

/// The bracket level of every token and the innermost open bracket of the
/// stack (`Lexer::paren`, which the parser's "was never closed" error reads),
/// against the brackets of the reference token stream: after each bracket
/// token, the level is the number of unclosed openers and the stack top is the
/// innermost one (its character, line and byte column).
fn bracket_state_mismatch(source: &str, expected: &str) -> Option<String> {
    use workflow_pyast::generated::tokens::{LBRACE, LPAR, LSQB, RBRACE, RPAR, RSQB};
    let mut lx = Lexer::new(source, "<string>");
    let src = lx.source().to_vec();
    let mut line_starts = vec![0];
    line_starts.extend(
        src.iter()
            .enumerate()
            .filter(|(_, &b)| b == b'\n')
            .map(|(i, _)| i + 1),
    );
    let mut stack: Vec<(u8, i32, i32)> = Vec::new();
    for line in expected.lines() {
        let parts: Vec<&str> = line.split(' ').collect();
        if parts[0] != "T" {
            continue;
        }
        let ty: i32 = parts[1].parse().ok()?;
        let lineno: i32 = parts[2].parse().ok()?;
        let char_col: usize = parts[3].parse().ok()?;
        let t = lx.next_token();
        if [LPAR, LSQB, LBRACE].contains(&ty) {
            let start = line_starts[(lineno - 1) as usize];
            let text = String::from_utf8_lossy(&src[start..]).into_owned();
            let byte_col: usize = text.chars().take(char_col).map(char::len_utf8).sum();
            stack.push((src[start + byte_col], lineno, byte_col as i32));
        } else if [RPAR, RSQB, RBRACE].contains(&ty) {
            stack.pop();
        }
        if t.level as usize != stack.len() {
            return Some(format!("{line}: level {} want {}", t.level, stack.len()));
        }
        if let Some(&top) = stack.last() {
            if lx.paren(stack.len() - 1) != top {
                return Some(format!(
                    "{line}: paren {:?} want {top:?}",
                    lx.paren(stack.len() - 1)
                ));
            }
        }
    }
    None
}

#[test]
fn lexer_matches_the_c_tokenizer() {
    if !reference_python() {
        skip("python3 is not CPython 3.14 with Unicode 16.0.0");
        return;
    }
    let seed = std::env::var("PYAST_SEED").unwrap_or_else(|_| "0".to_owned());
    let mut args = vec!["tokens", "--seed", seed.as_str()];
    if full() {
        args.push("--full");
    }
    let data = run_python(&crate_dir().join("tools/oracle.py"), &args);
    let cases = parse_cases(&data);
    assert!(cases.len() > 1000, "corpus too small: {}", cases.len());
    let mut failures = Vec::new();
    for case in &cases {
        let got = rust_events(&case.source, case.name.starts_with("werror:"));
        if got != case.expected {
            failures.push(case);
        } else if let Some(m) = bracket_state_mismatch(&case.source, &case.expected) {
            eprintln!("BRACKETS {}: {m}", case.name);
            failures.push(case);
        }
    }
    for case in failures.iter().take(15) {
        let got = rust_events(&case.source, case.name.starts_with("werror:"));
        let (e, g): (Vec<&str>, Vec<&str>) =
            (case.expected.lines().collect(), got.lines().collect());
        let i = e
            .iter()
            .zip(&g)
            .position(|(a, b)| a != b)
            .unwrap_or(e.len().min(g.len()));
        eprintln!(
            "MISMATCH {} source={:?}\n  at event {i}\n  expected: {:?}\n  got:      {:?}",
            case.name,
            case.source.chars().take(300).collect::<String>(),
            e.get(i),
            g.get(i)
        );
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ",
        failures.len(),
        cases.len()
    );
    eprintln!("{} cases identical", cases.len());
}
