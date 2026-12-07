//! The parity-harness operations of `workflow-pyast` (D-017): `pyast.parse` and
//! `pyast.walk`, mirroring `pyast_parse` and `pyast_walk` of
//! `rust/parity/adapters/parity_wrappers.py`: `ast.parse(source, filename=...)`
//! as `_static_import_closure` calls it.
//!
//! `pyast.parse` answers `{ok, error: {class, str, lineno} | null, warnings:
//! [[category, filename, lineno, message]], walk: [class names in ast.walk
//! order], payloads: [what the closure reads of Import, ImportFrom and Call
//! nodes]}`. Every failure is data: a `SyntaxError` (or subclass) and any other
//! exception (`MemoryError` at the depth limit, `ValueError`,
//! `UnicodeDecodeError`; their `lineno` is null), since the latter pass through
//! the closure's `except SyntaxError` and their class and text are what the
//! caller then reports. A warning's filename is the one given to the parse
//! (`Warning::format` builds the line `showwarning` prints before the source
//! line it reads from disk).
//! `SyntaxError.text` and `.offset` are not answered: CPython reads the error
//! line from the file named `filename` when one exists, the port from the
//! source, and the closure uses only `str(exc)`.
//!
//! `pyast.walk` answers `[[class, detail]]` for every node `ast.walk` visits
//! (detail: a Name's id, an Attribute's attr, an alias's `[name, asname]`, an
//! ImportFrom's `[module, level]`, a def's or class's name, an arg's or keyword's
//! arg, a Constant's type name, else null); the parse's exception is an
//! exception frame.

use serde_json::{json, Map, Value};
use workflow_pyast::ast::{Ast, Const, Item, Kind, NodeId, F};
use workflow_pyast::errors::PyErr;
use workflow_pyast::{parse, Options};

use crate::fingerprint_ops::Frame;
use crate::pure_state_ops::{json_frame, BadArgs, Call};

fn exception_frame(err: &PyErr) -> Frame {
    Frame {
        tag: "exception",
        payload: format!("{}: {err}", err.class_name()).into_bytes(),
    }
}

fn ident(ast: &Ast, id: NodeId, name: &str) -> Value {
    match ast.field(id, name) {
        Some(F::Ident(s)) => json!(&**s),
        _ => Value::Null,
    }
}

fn int(ast: &Ast, id: NodeId, name: &str) -> Value {
    match ast.field(id, name) {
        Some(F::Int(n)) => json!(n),
        _ => Value::Null,
    }
}

fn node(ast: &Ast, id: NodeId, name: &str) -> Option<NodeId> {
    match ast.field(id, name) {
        Some(F::Node(c)) => Some(*c),
        _ => None,
    }
}

/// What `_static_import_closure` reads of a node, as `_pyast_closure_payload` answers it.
pub(crate) fn closure_payload(ast: &Ast, id: NodeId) -> Option<Value> {
    match ast.node(id).kind {
        Kind::Import => {
            let names: Vec<Value> = match ast.field(id, "names") {
                Some(F::Seq(items)) => items
                    .iter()
                    .filter_map(|f| match f {
                        F::Node(a) => Some(ident(ast, *a, "name")),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(json!(["Import", names]))
        }
        Kind::ImportFrom => Some(json!([
            "ImportFrom",
            ident(ast, id, "module"),
            int(ast, id, "level")
        ])),
        Kind::Call => {
            let func = node(ast, id, "func")?;
            Some(match ast.node(func).kind {
                Kind::Attribute => json!(["Call", "Attribute", ident(ast, func, "attr")]),
                Kind::Name => json!(["Call", "Name", ident(ast, func, "id")]),
                k => json!(["Call", k.name(), Value::Null]),
            })
        }
        _ => None,
    }
}

fn detail(ast: &Ast, id: NodeId) -> Value {
    match ast.node(id).kind {
        Kind::Name => ident(ast, id, "id"),
        Kind::Attribute => ident(ast, id, "attr"),
        Kind::Alias => json!([ident(ast, id, "name"), ident(ast, id, "asname")]),
        Kind::ImportFrom => json!([ident(ast, id, "module"), int(ast, id, "level")]),
        Kind::FunctionDef | Kind::AsyncFunctionDef | Kind::ClassDef => ident(ast, id, "name"),
        Kind::Arg | Kind::Keyword => ident(ast, id, "arg"),
        Kind::Constant => match ast.field(id, "value") {
            Some(F::Const(c)) => json!(c.type_name()),
            _ => json!(Const::None.type_name()),
        },
        _ => Value::Null,
    }
}

/// Run the op `pyast.<name>`; `Ok(None)` when the name is not one of these ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("pyast.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let source = c.string(Some(0), "source")?;
    let filename = c.string(Some(1), "filename")?;
    let result = parse(source, filename, Options::default());
    match name {
        "parse" => {
            let (warnings, ok, error, walk, payloads) = match &result {
                Ok(p) => {
                    let mut walk = Vec::new();
                    let mut payloads = Vec::new();
                    for item in p.ast.walk(p.root) {
                        walk.push(json!(item.kind(&p.ast).name()));
                        if let Item::Node(id) = item {
                            if let Some(v) = closure_payload(&p.ast, id) {
                                payloads.push(v);
                            }
                        }
                    }
                    (&p.warnings, true, Value::Null, walk, payloads)
                }
                Err(f) => {
                    let lineno = match &f.err {
                        PyErr::Syntax(e) => json!(e.lineno),
                        _ => Value::Null,
                    };
                    (
                        &f.warnings,
                        false,
                        json!({"class": f.err.class_name(), "str": f.err.to_string(), "lineno": lineno}),
                        Vec::new(),
                        Vec::new(),
                    )
                }
            };
            let warnings: Vec<Value> = warnings
                .iter()
                .map(|w| json!([w.category.name(), filename, w.lineno, w.message]))
                .collect();
            Ok(Some(json_frame(&json!({
                "ok": ok,
                "error": error,
                "warnings": warnings,
                "walk": walk,
                "payloads": payloads,
            }))))
        }
        "walk" => match &result {
            Ok(p) => {
                let items: Vec<Value> = p
                    .ast
                    .walk(p.root)
                    .map(|item| match item {
                        Item::Node(id) => json!([p.ast.node(id).kind.name(), detail(&p.ast, id)]),
                        Item::Simple(k) => json!([k.name(), Value::Null]),
                    })
                    .collect();
                Ok(Some(json_frame(&Value::Array(items))))
            }
            Err(f) => Ok(Some(exception_frame(&f.err))),
        },
        _ => Err(format!("unknown op {op:?}")),
    }
}
