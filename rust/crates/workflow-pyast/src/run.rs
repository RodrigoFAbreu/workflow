//! `ast.parse(source, filename)`: `compile()`'s checks before parsing and of
//! the `__future__` imports after it,
//! `_PyPegen_run_parser` (the first pass and, on failure, the second pass with
//! the `invalid_*` rules) and `_Pypegen_set_syntax_error` with its tokenize-to-the-end check.

use crate::ast::{Ast, NodeId};
use crate::errors::{PyErr, SyntaxError, SyntaxErrorClass, Warning};
use crate::generated::parser::parse_file;
use crate::generated::tokens::{DEDENT, ENDMARKER, ERRORTOKEN, INDENT};
use crate::lexer::Done;
use crate::pegen::{Options, Parser, V};

/// A parsed module.
pub struct Parsed {
    /// The node arena.
    pub ast: Ast,
    /// The `Module` node.
    pub root: NodeId,
    /// The warnings emitted, in order.
    pub warnings: Vec<Warning>,
    /// The deepest rule-call depth the parse reached (`MAXSTACK` is the limit).
    pub peak_rule_depth: i32,
}

/// A failed parse: the exception `ast.parse` raises, and the warnings emitted
/// before it.
#[derive(Debug)]
pub struct Failure {
    /// The exception.
    pub err: PyErr,
    /// The warnings emitted, in order.
    pub warnings: Vec<Warning>,
}

/// `_PyPegen_tokenize_full_source_to_check_for_errors`.
fn tokenize_full_source_to_check_for_errors(p: &mut Parser) {
    let current = p.known_err_token.unwrap_or(p.fill() - 1);
    let current_err_line = p.toks[current].lineno;
    let saved = p.lx.err.take();
    loop {
        let t = p.lx.next_token();
        if t.kind == ERRORTOKEN {
            if p.err_occurred() {
                break;
            }
            if p.lx.level != 0 {
                let (_, error_lineno, _) = p.lx.paren(p.lx.level - 1);
                if current_err_line > error_lineno {
                    p.raise_unclosed_parentheses_error();
                }
            }
            break;
        }
        if t.kind == ENDMARKER {
            break;
        }
    }
    // A new tokenizer error wins, unless it comes from inside an f-string.
    if !(p.err_occurred() && p.lx.mode_stack_index() == 0) {
        p.lx.err = saved;
    }
}

/// `_Pypegen_set_syntax_error`.
fn set_syntax_error(p: &mut Parser, last_token: usize) {
    if p.err_occurred() {
        let tok_ok = p.lx.done == Done::Ok;
        if tok_ok && matches!(p.lx.err, Some(PyErr::Syntax(_))) {
            tokenize_full_source_to_check_for_errors(p);
        }
        return;
    }
    if p.fill() == 0 {
        p.raise_error(
            SyntaxErrorClass::SyntaxError,
            false,
            "error at start before reading any input".to_owned(),
        );
    }
    let t = p.toks[last_token].clone();
    if t.ty == ERRORTOKEN && p.lx.done == Done::Eof {
        if p.lx.level != 0 {
            p.raise_unclosed_parentheses_error();
        } else {
            p.raise_error(
                SyntaxErrorClass::SyntaxError,
                false,
                "unexpected EOF while parsing".to_owned(),
            );
        }
        return;
    }
    if t.ty == INDENT || t.ty == DEDENT {
        let msg = if t.ty == INDENT {
            "unexpected indent"
        } else {
            "unexpected unindent"
        };
        p.raise_error(SyntaxErrorClass::IndentationError, false, msg.to_owned());
        return;
    }
    p.raise_known_location_of(&Some(V::Tok(last_token)), "invalid syntax".to_owned());
    tokenize_full_source_to_check_for_errors(p);
}

/// The `__future__` features CPython 3.14 knows (Python/future.c).
const FUTURE_FEATURES: [&str; 10] = [
    "nested_scopes",
    "generators",
    "division",
    "absolute_import",
    "with_statement",
    "print_function",
    "unicode_literals",
    "barry_as_FLUFL",
    "generator_stop",
    "annotations",
];

/// `future_parse` and `future_check_features` (Python/future.c), which
/// `compile()` runs on the AST even for `ast.parse`: the leading
/// `from __future__ import ...` statements (after an optional docstring) must
/// name known features.
fn check_future(ast: &Ast, root: NodeId, filename: &str) -> Option<PyErr> {
    use crate::ast::{Const, Kind, F};
    let Some(F::Seq(body)) = ast.field(root, "body") else {
        return None;
    };
    let stmts: Vec<NodeId> = body
        .iter()
        .filter_map(|f| match f {
            F::Node(id) => Some(*id),
            _ => None,
        })
        .collect();
    let mut i = 0;
    if let Some(&first) = stmts.first() {
        if ast.node(first).kind == Kind::Expr {
            if let Some(F::Node(v)) = ast.field(first, "value") {
                if ast.node(*v).kind == Kind::Constant
                    && matches!(ast.field(*v, "value"), Some(F::Const(Const::Str(_))))
                {
                    i = 1;
                }
            }
        }
    }
    for &s in &stmts[i..] {
        let n = ast.node(s);
        if n.kind != Kind::ImportFrom || !matches!(ast.field(s, "level"), Some(F::Int(0))) {
            return None;
        }
        if !matches!(ast.field(s, "module"), Some(F::Ident(m)) if &**m == "__future__") {
            return None;
        }
        let Some(F::Seq(names)) = ast.field(s, "names") else {
            continue;
        };
        for alias in names {
            let F::Node(a) = alias else { continue };
            let Some(F::Ident(feature)) = ast.field(*a, "name") else {
                continue;
            };
            if FUTURE_FEATURES.contains(&&**feature) {
                continue;
            }
            let msg = if &**feature == "braces" {
                "not a chance".to_owned()
            } else {
                // `%.100s`: at most 100 bytes, an incomplete last character dropped.
                let b = &feature.as_bytes()[..feature.len().min(100)];
                let name = std::str::from_utf8(b).unwrap_or_else(|e| {
                    std::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or_default()
                });
                format!("future feature {name} is not defined")
            };
            let l = ast.node(*a).loc;
            return Some(PyErr::Syntax(SyntaxError {
                class: SyntaxErrorClass::SyntaxError,
                msg,
                filename: Some(filename.to_owned()),
                lineno: Some(i64::from(l.lineno)),
                offset: Some(i64::from(l.col_offset) + 1),
                text: None,
                end_lineno: Some(i64::from(l.end_lineno)),
                end_offset: Some(i64::from(l.end_col_offset) + 1),
            }));
        }
    }
    None
}

/// `reset_parser_state_for_error_pass`.
fn reset_for_error_pass(p: &mut Parser) {
    p.last_stmt_location = Default::default();
    p.clear_memos();
    p.mark = 0;
    p.call_invalid_rules = true;
}

/// `_PyPegen_run_parser` over an already created parser.
fn run_parser(p: &mut Parser) -> Option<NodeId> {
    let res = parse_file(p);
    debug_assert_eq!(p.level, 0);
    if res.is_some() && p.err_occurred() {
        return None;
    }
    let Some(res) = res else {
        if p.err_occurred() && !matches!(p.lx.err, Some(PyErr::Syntax(_))) {
            return None;
        }
        let last_token = p.fill() - 1;
        reset_for_error_pass(p);
        parse_file(p);
        set_syntax_error(p, last_token);
        if !p.err_occurred() {
            // CPython always leaves an exception here; keep a generic one.
            p.raise_known_location_of(&Some(V::Tok(last_token)), "invalid syntax".to_owned());
        }
        return None;
    };
    match res {
        V::Node(id) => Some(id),
        _ => None,
    }
}

/// Parse on the current thread.
///
/// **The caller provides the stack.** The deepest input `MAXSTACK` admits
/// needs about 12-16 MB of stack in an unoptimized build (and more than the
/// 2 MB of a default spawned thread in an optimized one); on a smaller stack
/// such an input aborts the process. Use [`parse`], which runs on a thread with
/// [`PARSE_STACK_BYTES`], unless the caller already runs on such a thread (the
/// differential tests do, to parse many sources on one thread).
#[doc(hidden)]
pub fn parse_here(source: &str, filename: &str, opts: Options) -> Result<Parsed, Box<Failure>> {
    if source.as_bytes().contains(&0) {
        return Err(Box::new(Failure {
            err: PyErr::Syntax(SyntaxError {
                class: SyntaxErrorClass::SyntaxError,
                msg: "source code string cannot contain null bytes".to_owned(),
                filename: None,
                lineno: None,
                offset: None,
                text: None,
                end_lineno: None,
                end_offset: None,
            }),
            warnings: Vec::new(),
        }));
    }
    let mut p = Parser::new(source, filename, opts);
    let root = run_parser(&mut p);
    let warnings = std::mem::take(&mut p.lx.warnings);
    if let Some(root) = root {
        if p.lx.err.is_none() {
            if let Some(err) = check_future(&p.ast, root, filename) {
                return Err(Box::new(Failure { err, warnings }));
            }
        }
    }
    match (root, p.lx.err.take()) {
        (Some(root), None) => Ok(Parsed {
            ast: std::mem::take(&mut p.ast),
            root,
            warnings,
            peak_rule_depth: p.peak_level,
        }),
        (_, Some(err)) => Err(Box::new(Failure { err, warnings })),
        (None, None) => Err(Box::new(Failure {
            err: PyErr::System("parser returned NULL without an exception".to_owned()),
            warnings,
        })),
    }
}

/// The stack the parse thread gets: room for `MAXSTACK` nested rule calls of
/// the generated parser in an unoptimized build, with a wide margin.
pub const PARSE_STACK_BYTES: usize = 256 << 20;

/// `ast.parse(source, filename)` with Python's default configuration given by
/// `opts`. Runs on a thread of its own with [`PARSE_STACK_BYTES`] of stack, so
/// the deepest input the depth limit admits never overflows the Rust stack.
///
/// When the system refuses the thread (an address-space limit below its
/// stack, too many threads), the result is a `MemoryError` failure, not a panic.
pub fn parse(source: &str, filename: &str, opts: Options) -> Result<Parsed, Box<Failure>> {
    parse_with_stack(source, filename, opts, PARSE_STACK_BYTES)
}

/// [`parse`] with a given stack size for the parse thread.
fn parse_with_stack(
    source: &str,
    filename: &str,
    opts: Options,
    stack_bytes: usize,
) -> Result<Parsed, Box<Failure>> {
    let (source, filename) = (source.to_owned(), filename.to_owned());
    let spawned = std::thread::Builder::new()
        .name("pyast-parse".to_owned())
        .stack_size(stack_bytes)
        .spawn(move || parse_here(&source, &filename, opts));
    match spawned {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e)),
        Err(e) => Err(Box::new(Failure {
            err: PyErr::Memory(format!(
                "cannot start the parser thread with a {stack_bytes}-byte stack: {e}"
            )),
            warnings: Vec::new(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_parse_thread_is_a_memory_error() {
        // No system maps a 2^60-byte stack, so the spawn fails the way it does
        // under a tight address-space limit.
        let r = parse_with_stack("x = 1\n", "x.py", Options::default(), 1 << 60);
        let f = r.err().expect("the spawn fails");
        assert_eq!(f.err.class_name(), "MemoryError");
        assert!(f
            .err
            .to_string()
            .starts_with("cannot start the parser thread"));
    }

    #[test]
    fn parse_works_on_its_thread() {
        assert!(parse("x = 1\n", "x.py", Options::default()).is_ok());
    }
}
