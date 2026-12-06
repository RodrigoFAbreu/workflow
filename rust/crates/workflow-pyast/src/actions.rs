//! The grammar actions' helpers: a port of `Parser/action_helpers.c` and of the
//! action macros of `Parser/pegen.h` (`CHECK`, `CHECK_VERSION`, the `RAISE_*`
//! family, `EXTRA`), over the dynamic values of [`crate::pegen::V`].
//!
//! Every function takes the parser first and its C arguments in order, as the
//! generated actions call them; `R` (`Option<V>`) is a C pointer, `None` is
//! `NULL`, and `Loc` is an `EXTRA` location.

use std::rc::Rc;
use std::sync::Arc;

use crate::ast::{Const, Kind, Loc, NodeId, PyStr, F};
use crate::errors::{PyErr, SyntaxErrorClass};
use crate::generated::tokens::{DOT, ELLIPSIS, NOTEQUAL};
use crate::pegen::{Aux, Parser, CURRENT_POS, R, V};
use crate::strings::{self, DecodeError};

// ------------------------------------------------------------------ values

fn seq_of(r: &R) -> Vec<V> {
    match r {
        Some(V::Seq(items)) => items.as_ref().clone(),
        _ => Vec::new(),
    }
}

fn seq(items: Vec<V>) -> R {
    Some(V::Seq(Rc::new(items)))
}

fn opt(v: &V) -> R {
    match v {
        V::Null => None,
        other => Some(other.clone()),
    }
}

fn node_id(r: &R) -> Option<NodeId> {
    match r {
        Some(V::Node(id)) => Some(*id),
        _ => None,
    }
}

fn kind(p: &Parser, r: &R) -> Option<Kind> {
    node_id(r).map(|id| p.ast.node(id).kind)
}

fn f_to_v(f: &F) -> R {
    match f {
        F::Null => None,
        F::Node(id) => Some(V::Node(*id)),
        F::Simple(k) => Some(V::Simple(*k)),
        F::Seq(items) => seq(items.iter().map(|x| f_to_v(x).unwrap_or(V::Null)).collect()),
        F::Ident(s) => Some(V::Ident(s.clone())),
        F::Int(n) => Some(V::Int(*n)),
        F::Str(s) => Some(V::PStr(s.clone())),
        F::Const(c) => Some(V::Const(c.clone())),
    }
}

/// A field of a node, by name.
pub fn field(p: &Parser, r: &R, name: &str) -> R {
    let id = node_id(r)?;
    p.ast.field(id, name).and_then(f_to_v)
}

fn loc_of(p: &Parser, r: &R) -> Loc {
    match node_id(r) {
        Some(id) => p.ast.node(id).loc,
        None => Loc::default(),
    }
}

fn extra_expr(p: &Parser, head: &R, tail: &R) -> Loc {
    let (h, t) = (loc_of(p, head), loc_of(p, tail));
    Loc {
        lineno: h.lineno,
        col_offset: h.col_offset,
        end_lineno: t.end_lineno,
        end_col_offset: t.end_col_offset,
    }
}

fn aux(r: &R) -> Option<&Aux> {
    match r {
        Some(V::Aux(a)) => Some(a),
        _ => None,
    }
}

fn int_of(r: &R) -> i64 {
    match r {
        Some(V::Int(n)) => *n,
        _ => 0,
    }
}

fn ident_of(r: &R) -> Option<Arc<str>> {
    match r {
        Some(V::Ident(s)) | Some(V::Str(s)) => Some(s.clone()),
        Some(V::PStr(s)) => Some(s.to_string_lossy().into()),
        _ => None,
    }
}

fn const_str(p: &Parser, r: &R) -> Option<PyStr> {
    match field(p, r, "value") {
        Some(V::Const(Const::Str(s))) => Some(s),
        _ => None,
    }
}

fn is_empty_str_constant(p: &Parser, r: &R) -> bool {
    kind(p, r) == Some(Kind::Constant) && const_str(p, r).is_some_and(|s| s.is_empty())
}

/// C truthiness of a pointer or an int.
pub fn truthy(r: &R) -> bool {
    match r {
        None => false,
        Some(V::Int(n)) => *n != 0,
        Some(_) => true,
    }
}

/// C `==` of two values (pointers by identity, ints and enums by value).
pub fn eq(a: &R, b: &R) -> R {
    let r = match (a, b) {
        (None, None) => true,
        (Some(V::Int(x)), Some(V::Int(y))) => x == y,
        (Some(V::Simple(x)), Some(V::Simple(y))) => x == y,
        (Some(V::Node(x)), Some(V::Node(y))) => x == y,
        (Some(V::Tok(x)), Some(V::Tok(y))) => x == y,
        _ => false,
    };
    Some(V::Int(i64::from(r)))
}

/// C `!=`.
pub fn ne(a: &R, b: &R) -> R {
    Some(V::Int(i64::from(!truthy(&eq(a, b)))))
}

/// C `-` of ints.
pub fn sub(a: &R, b: &R) -> R {
    Some(V::Int(int_of(a) - int_of(b)))
}

/// C `!`.
pub fn not(a: &R) -> R {
    Some(V::Int(i64::from(!truthy(a))))
}

/// `x->v.Name.id`.
pub fn name_id(p: &mut Parser, r: R) -> R {
    field(p, &r, "id")
}

/// `x->v.<Kind>.<field>`.
pub fn node_field(p: &mut Parser, r: R, name: &str) -> R {
    field(p, &r, name)
}

/// `x->kind`: an `AugOperator`'s operator or a node's kind.
pub fn kind_of(p: &mut Parser, r: R) -> R {
    match &r {
        Some(V::Aux(a)) => match a.as_ref() {
            Aux::AugOp(k) => Some(V::Simple(*k)),
            _ => None,
        },
        _ => kind(p, &r).map(V::Simple),
    }
}

/// `x->key` and `x->value` of a `KeyValuePair`.
pub fn aux_field(_p: &mut Parser, r: R, name: &str) -> R {
    match aux(&r)? {
        Aux::KeyValue(k, v) => {
            if name == "key" {
                k.clone()
            } else {
                v.clone()
            }
        }
        _ => None,
    }
}

/// `x->lineno`, `x->col_offset`, `x->end_lineno`, `x->end_col_offset` or
/// `x->level` of a token or a node.
pub fn attr_int(p: &mut Parser, r: R, name: &str) -> R {
    if let (Some(V::Tok(i)), "level") = (&r, name) {
        return Some(V::Int(i64::from(p.toks[*i].level)));
    }
    let (l, c, el, ec) = p.span(&r);
    Some(V::Int(match name {
        "lineno" => l,
        "col_offset" => c,
        "end_lineno" => el,
        _ => ec,
    }))
}

/// `p->mark`.
pub fn mark(p: &mut Parser) -> R {
    Some(V::Int(p.mark as i64))
}

/// `p->tokens[i]`.
pub fn token_at(p: &mut Parser, i: R) -> R {
    let i = int_of(&i);
    if i < 0 || i as usize >= p.toks.len() {
        return None;
    }
    Some(V::Tok(i as usize))
}

/// `PyBytes_AS_STRING(t->bytes)`.
pub fn token_str(p: &mut Parser, t: R) -> R {
    match t {
        Some(V::Tok(i)) => Some(V::Str(String::from_utf8_lossy(p.tok_bytes(i)).into())),
        _ => None,
    }
}

/// `asdl_seq_LEN`.
pub fn seq_len(_p: &mut Parser, s: R) -> R {
    Some(V::Int(seq_of(&s).len() as i64))
}

/// `asdl_seq_GET`.
pub fn seq_get(_p: &mut Parser, s: R, i: R) -> R {
    seq_of(&s).get(int_of(&i) as usize).and_then(opt)
}

/// `PyErr_Occurred()`.
pub fn err_occurred(p: &mut Parser) -> R {
    Some(V::Int(i64::from(p.err_occurred())))
}

// ------------------------------------------------------------------ macros

/// `CHECK(type, result)`.
pub fn check(p: &mut Parser, r: R) -> R {
    if r.is_none() {
        p.error_indicator = true;
    }
    r
}

/// `CHECK_NULL_ALLOWED(type, result)`.
pub fn check_null_allowed(p: &mut Parser, r: R) -> R {
    if r.is_none() && p.err_occurred() {
        p.error_indicator = true;
    }
    r
}

/// `CHECK_VERSION(type, version, msg, node)`.
pub fn check_version(p: &mut Parser, version: i64, msg: &str, node: R) -> R {
    if node.is_none() {
        p.error_indicator = true;
        return None;
    }
    if i64::from(p.feature_version) < version {
        p.error_indicator = true;
        return raise_syntax_error(
            p,
            "%s only supported in Python 3.%i and greater",
            vec![Some(V::Str(msg.into())), Some(V::Int(version))],
        );
    }
    node
}

/// `NEW_TYPE_COMMENT(p, tc)`.
pub fn new_type_comment(p: &mut Parser, tc: R) -> R {
    match tc {
        Some(V::Tok(i)) => Some(V::PStr(PyStr::from_text(&String::from_utf8_lossy(
            p.tok_bytes(i),
        )))),
        _ => None,
    }
}

fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c if !crate::unicode::is_printable(c as u32) => {
                let cp = c as u32;
                if cp < 0x100 {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else if cp < 0x10000 {
                    out.push_str(&format!("\\u{cp:04x}"));
                } else {
                    out.push_str(&format!("\\U{cp:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// A `PyUnicode_FromFormat`-style message: `%s`, `%U`, `%S`, `%R`, `%d`, `%i`, `%c`, `%%`.
pub fn format_c(msg: &str, args: &[R]) -> String {
    let mut out = String::new();
    let mut it = args.iter();
    let mut chars = msg.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(spec) = chars.next() else { break };
        if spec == '%' {
            out.push('%');
            continue;
        }
        let arg = it.next().cloned().flatten();
        match (spec, arg) {
            ('s' | 'U' | 'S', Some(V::Str(s) | V::Ident(s))) => out.push_str(&s),
            ('s' | 'U' | 'S', Some(V::PStr(s))) => out.push_str(&s.to_string_lossy()),
            ('R', Some(V::Str(s) | V::Ident(s))) => out.push_str(&repr_str(&s)),
            ('R', Some(V::PStr(s))) => out.push_str(&repr_str(&s.to_string_lossy())),
            ('d' | 'i', Some(V::Int(n))) => out.push_str(&n.to_string()),
            ('c', Some(V::Int(n))) => out.push(char::from_u32(n as u32).unwrap_or('?')),
            ('c', Some(V::Str(s))) => out.push_str(&s),
            (_, Some(V::Str(s))) => out.push_str(&s),
            _ => out.push_str("(null)"),
        }
    }
    out
}

/// `RAISE_SYNTAX_ERROR(msg, ...)`.
pub fn raise_syntax_error(p: &mut Parser, msg: &str, args: Vec<R>) -> R {
    p.raise_error(SyntaxErrorClass::SyntaxError, false, format_c(msg, &args));
    None
}

/// `RAISE_INDENTATION_ERROR(msg, ...)`.
pub fn raise_indentation_error(p: &mut Parser, msg: &str, args: Vec<R>) -> R {
    p.raise_error(
        SyntaxErrorClass::IndentationError,
        false,
        format_c(msg, &args),
    );
    None
}

/// `RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN(msg, ...)`.
pub fn raise_syntax_error_on_next_token(p: &mut Parser, msg: &str, args: Vec<R>) -> R {
    p.raise_error(SyntaxErrorClass::SyntaxError, true, format_c(msg, &args));
    None
}

/// `RAISE_SYNTAX_ERROR_KNOWN_LOCATION(a, msg, ...)`.
pub fn raise_syntax_error_known_location(p: &mut Parser, a: R, msg: &str, args: Vec<R>) -> R {
    let (l, c, el, ec) = p.span(&a);
    p.raise_known(
        SyntaxErrorClass::SyntaxError,
        l,
        c,
        el,
        ec,
        format_c(msg, &args),
    );
    None
}

/// `RAISE_SYNTAX_ERROR_KNOWN_RANGE(a, b, msg, ...)`.
pub fn raise_syntax_error_known_range(p: &mut Parser, a: R, b: R, msg: &str, args: Vec<R>) -> R {
    let (l, c, _, _) = p.span(&a);
    let (_, _, el, ec) = p.span(&b);
    p.raise_known(
        SyntaxErrorClass::SyntaxError,
        l,
        c,
        el,
        ec,
        format_c(msg, &args),
    );
    None
}

/// `RAISE_SYNTAX_ERROR_STARTING_FROM(a, msg, ...)`.
pub fn raise_syntax_error_starting_from(p: &mut Parser, a: R, msg: &str, args: Vec<R>) -> R {
    let (l, c, _, _) = p.span(&a);
    p.raise_known(
        SyntaxErrorClass::SyntaxError,
        l,
        c,
        CURRENT_POS,
        CURRENT_POS,
        format_c(msg, &args),
    );
    None
}

/// `RAISE_ERROR_KNOWN_LOCATION(p, PyExc_SyntaxError, lineno, col, end_lineno, end_col, msg, ...)`.
pub fn raise_error_known_location(
    p: &mut Parser,
    lineno: R,
    col: R,
    end_lineno: R,
    end_col: R,
    msg: &str,
    args: Vec<R>,
) -> R {
    p.raise_known(
        SyntaxErrorClass::SyntaxError,
        int_of(&lineno),
        int_of(&col),
        int_of(&end_lineno),
        int_of(&end_col),
        format_c(msg, &args),
    );
    None
}

/// `TARGETS_TYPE`.
pub const STAR_TARGETS: i64 = 0;
/// `DEL_TARGETS`.
pub const DEL_TARGETS: i64 = 1;
/// `FOR_TARGETS`.
pub const FOR_TARGETS: i64 = 2;

/// `_PyPegen_get_invalid_target`.
fn get_invalid_target(p: &Parser, e: &R, targets_type: i64) -> R {
    let k = kind(p, e)?;
    match k {
        Kind::List | Kind::Tuple => {
            for item in seq_of(&field(p, e, "elts")) {
                let child = get_invalid_target(p, &opt(&item), targets_type);
                if child.is_some() {
                    return child;
                }
            }
            None
        }
        Kind::Starred => {
            if targets_type == DEL_TARGETS {
                return e.clone();
            }
            get_invalid_target(p, &field(p, e, "value"), targets_type)
        }
        Kind::Compare => {
            if targets_type == FOR_TARGETS {
                let first = seq_of(&field(p, e, "ops")).first().cloned();
                if matches!(first, Some(V::Simple(Kind::In))) {
                    return get_invalid_target(p, &field(p, e, "left"), targets_type);
                }
                return None;
            }
            e.clone()
        }
        Kind::Name | Kind::Subscript | Kind::Attribute => None,
        _ => e.clone(),
    }
}

/// `RAISE_SYNTAX_ERROR_INVALID_TARGET(type, e)`.
pub fn raise_syntax_error_invalid_target(p: &mut Parser, targets_type: R, e: R) -> R {
    let t = int_of(&targets_type);
    let invalid = get_invalid_target(p, &e, t);
    let invalid = check_null_allowed(p, invalid);
    if invalid.is_some() {
        let msg = if t == STAR_TARGETS || t == FOR_TARGETS {
            "cannot assign to %s"
        } else {
            "cannot delete %s"
        };
        let name = get_expr_name(p, invalid.clone());
        return raise_syntax_error_known_location(p, invalid, msg, vec![name]);
    }
    None
}

// ------------------------------------------------------------------ sequences

/// `_PyPegen_dummy_name`.
pub fn dummy_name(p: &mut Parser) -> R {
    Some(V::Node(p.dummy))
}

/// `_PyPegen_singleton_seq`.
pub fn singleton_seq(_p: &mut Parser, a: R) -> R {
    seq(vec![a.unwrap_or(V::Null)])
}

/// `_PyPegen_seq_insert_in_front`.
pub fn seq_insert_in_front(p: &mut Parser, a: R, s: R) -> R {
    if s.is_none() {
        return singleton_seq(p, a);
    }
    let mut items = vec![a.unwrap_or(V::Null)];
    items.extend(seq_of(&s));
    seq(items)
}

/// `_PyPegen_seq_append_to_end`.
pub fn seq_append_to_end(p: &mut Parser, s: R, a: R) -> R {
    if s.is_none() {
        return singleton_seq(p, a);
    }
    let mut items = seq_of(&s);
    items.push(a.unwrap_or(V::Null));
    seq(items)
}

/// `_PyPegen_seq_flatten`.
pub fn seq_flatten(_p: &mut Parser, seqs: R) -> R {
    let mut out = Vec::new();
    for inner in seq_of(&seqs) {
        out.extend(seq_of(&Some(inner)));
    }
    seq(out)
}

/// `PyPegen_first_item(seq, type)`.
pub fn first_item(_p: &mut Parser, s: R) -> R {
    seq_of(&s).first().and_then(opt)
}

/// `PyPegen_last_item(seq, type)`.
pub fn last_item(_p: &mut Parser, s: R) -> R {
    seq_of(&s).last().and_then(opt)
}

/// `_PyPegen_join_names_with_dot`.
pub fn join_names_with_dot(p: &mut Parser, a: R, b: R) -> R {
    let (x, y) = (
        ident_of(&field(p, &a, "id"))?,
        ident_of(&field(p, &b, "id"))?,
    );
    let loc = extra_expr(p, &a, &b);
    p.mk(
        Kind::Name,
        vec![
            Some(V::Ident(format!("{x}.{y}").into())),
            Some(V::Simple(Kind::Load)),
        ],
        loc,
    )
}

/// `_PyPegen_seq_count_dots`.
pub fn seq_count_dots(p: &mut Parser, s: R) -> R {
    let mut n = 0;
    for item in seq_of(&s) {
        if let V::Tok(i) = item {
            match p.toks[i].ty {
                ELLIPSIS => n += 3,
                DOT => n += 1,
                _ => {}
            }
        }
    }
    Some(V::Int(n))
}

/// `_PyPegen_alias_for_star`.
pub fn alias_for_star(p: &mut Parser, loc: Loc) -> R {
    p.mk(Kind::Alias, vec![Some(V::Ident("*".into())), None], loc)
}

/// `_PyPegen_map_names_to_ids`.
pub fn map_names_to_ids(p: &mut Parser, s: R) -> R {
    let items = seq_of(&s)
        .iter()
        .map(|e| field(p, &opt(e), "id").unwrap_or(V::Null))
        .collect();
    seq(items)
}

/// `_PyPegen_cmpop_expr_pair`.
pub fn cmpop_expr_pair(_p: &mut Parser, cmpop: R, expr: R) -> R {
    let Some(V::Simple(k)) = cmpop else {
        return None;
    };
    Some(V::Aux(Rc::new(Aux::CmpopExpr(k, expr))))
}

/// `_PyPegen_get_cmpops`.
pub fn get_cmpops(_p: &mut Parser, s: R) -> R {
    let items = seq_of(&s)
        .iter()
        .map(|v| match v {
            V::Aux(a) => match a.as_ref() {
                Aux::CmpopExpr(k, _) => V::Simple(*k),
                _ => V::Null,
            },
            _ => V::Null,
        })
        .collect();
    seq(items)
}

/// `_PyPegen_get_exprs`.
pub fn get_exprs(_p: &mut Parser, s: R) -> R {
    let items = seq_of(&s)
        .iter()
        .map(|v| match v {
            V::Aux(a) => match a.as_ref() {
                Aux::CmpopExpr(_, e) => e.clone().unwrap_or(V::Null),
                _ => V::Null,
            },
            _ => V::Null,
        })
        .collect();
    seq(items)
}

fn set_seq_context(p: &mut Parser, s: R, ctx: Kind) -> Result<R, ()> {
    let items = seq_of(&s);
    if items.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match set_expr_context(p, opt(&item), Some(V::Simple(ctx))) {
            Some(v) => out.push(v),
            None => return Err(()),
        }
    }
    Ok(seq(out))
}

/// `_PyPegen_set_expr_context`.
pub fn set_expr_context(p: &mut Parser, e: R, ctx: R) -> R {
    let Some(V::Simple(ctx)) = ctx else { return e };
    let Some(k) = kind(p, &e) else { return e };
    let loc = loc_of(p, &e);
    let c = Some(V::Simple(ctx));
    match k {
        Kind::Name => {
            let id = field(p, &e, "id");
            p.mk(Kind::Name, vec![id, c], loc)
        }
        Kind::Tuple | Kind::List => {
            let elts = field(p, &e, "elts");
            let s = set_seq_context(p, elts, ctx).unwrap_or_default();
            if s.is_none() && p.err_occurred() {
                return None;
            }
            p.mk(k, vec![s, c], loc)
        }
        Kind::Subscript => {
            let (v, s) = (field(p, &e, "value"), field(p, &e, "slice"));
            p.mk(Kind::Subscript, vec![v, s, c], loc)
        }
        Kind::Attribute => {
            let (v, a) = (field(p, &e, "value"), field(p, &e, "attr"));
            p.mk(Kind::Attribute, vec![v, a, c], loc)
        }
        Kind::Starred => {
            let value = field(p, &e, "value");
            let inner = set_expr_context(p, value, c.clone())?;
            p.mk(Kind::Starred, vec![Some(inner), c], loc)
        }
        _ => e,
    }
}

/// `_PyPegen_key_value_pair`.
pub fn key_value_pair(_p: &mut Parser, key: R, value: R) -> R {
    Some(V::Aux(Rc::new(Aux::KeyValue(key, value))))
}

fn pair_parts(s: &R, first: bool) -> R {
    let items = seq_of(s)
        .iter()
        .map(|v| {
            let part = match v {
                V::Aux(a) => match a.as_ref() {
                    Aux::KeyValue(k, x) | Aux::KeyPattern(k, x) | Aux::NameDefault(k, x) => {
                        if first {
                            k.clone()
                        } else {
                            x.clone()
                        }
                    }
                    _ => None,
                },
                _ => None,
            };
            part.unwrap_or(V::Null)
        })
        .collect();
    seq(items)
}

/// `_PyPegen_get_keys`.
pub fn get_keys(_p: &mut Parser, s: R) -> R {
    pair_parts(&s, true)
}

/// `_PyPegen_get_values`.
pub fn get_values(_p: &mut Parser, s: R) -> R {
    pair_parts(&s, false)
}

/// `_PyPegen_key_pattern_pair`.
pub fn key_pattern_pair(_p: &mut Parser, key: R, pattern: R) -> R {
    Some(V::Aux(Rc::new(Aux::KeyPattern(key, pattern))))
}

/// `_PyPegen_get_pattern_keys`.
pub fn get_pattern_keys(_p: &mut Parser, s: R) -> R {
    pair_parts(&s, true)
}

/// `_PyPegen_get_patterns`.
pub fn get_patterns(_p: &mut Parser, s: R) -> R {
    pair_parts(&s, false)
}

/// `_PyPegen_name_default_pair`.
pub fn name_default_pair(p: &mut Parser, arg: R, value: R, tc: R) -> R {
    let arg = add_type_comment_to_arg(p, arg, tc)?;
    Some(V::Aux(Rc::new(Aux::NameDefault(Some(arg), value))))
}

/// `_PyPegen_slash_with_default`.
pub fn slash_with_default(_p: &mut Parser, plain_names: R, names_with_defaults: R) -> R {
    Some(V::Aux(Rc::new(Aux::SlashWithDefault(
        plain_names,
        names_with_defaults,
    ))))
}

/// `_PyPegen_star_etc`.
pub fn star_etc(_p: &mut Parser, vararg: R, kwonlyargs: R, kwarg: R) -> R {
    Some(V::Aux(Rc::new(Aux::StarEtc(vararg, kwonlyargs, kwarg))))
}

/// `_PyPegen_join_sequences`.
pub fn join_sequences(_p: &mut Parser, a: R, b: R) -> R {
    let mut items = seq_of(&a);
    items.extend(seq_of(&b));
    seq(items)
}

/// `_PyPegen_make_arguments`.
pub fn make_arguments(
    p: &mut Parser,
    slash_without_default: R,
    slash_with_default: R,
    plain_names: R,
    names_with_default: R,
    star_etc: R,
) -> R {
    let (swd_plain, swd_names) = match aux(&slash_with_default) {
        Some(Aux::SlashWithDefault(a, b)) => (a.clone(), b.clone()),
        _ => (None, None),
    };
    let posonlyargs = if slash_without_default.is_some() {
        slash_without_default
    } else if slash_with_default.is_some() {
        let names = pair_parts(&swd_names, true);
        join_sequences(p, swd_plain, names)
    } else {
        seq(Vec::new())
    };
    let posargs = if names_with_default.is_some() {
        let names = pair_parts(&names_with_default, true);
        if plain_names.is_some() {
            join_sequences(p, plain_names, names)
        } else {
            names
        }
    } else if plain_names.is_some() {
        plain_names
    } else {
        seq(Vec::new())
    };
    let posdefaults = match (slash_with_default.is_some(), names_with_default.is_some()) {
        (true, true) => {
            let a = pair_parts(&swd_names, false);
            let b = pair_parts(&names_with_default, false);
            join_sequences(p, a, b)
        }
        (false, true) => pair_parts(&names_with_default, false),
        (true, false) => pair_parts(&swd_names, false),
        (false, false) => seq(Vec::new()),
    };
    let (vararg, kwonly, kwarg) = match aux(&star_etc) {
        Some(Aux::StarEtc(a, b, c)) => (a.clone(), b.clone(), c.clone()),
        _ => (None, None, None),
    };
    let (kwonlyargs, kwdefaults) = if kwonly.is_some() {
        (pair_parts(&kwonly, true), pair_parts(&kwonly, false))
    } else {
        (seq(Vec::new()), seq(Vec::new()))
    };
    p.mk(
        Kind::Arguments,
        vec![
            posonlyargs,
            posargs,
            vararg,
            kwonlyargs,
            kwdefaults,
            kwarg,
            posdefaults,
        ],
        Loc::default(),
    )
}

/// `_PyPegen_empty_arguments`.
pub fn empty_arguments(p: &mut Parser) -> R {
    let e = || seq(Vec::new());
    p.mk(
        Kind::Arguments,
        vec![e(), e(), None, e(), e(), None, e()],
        Loc::default(),
    )
}

/// `_PyPegen_augoperator`.
pub fn augoperator(_p: &mut Parser, kind: R) -> R {
    let Some(V::Simple(k)) = kind else {
        return None;
    };
    Some(V::Aux(Rc::new(Aux::AugOp(k))))
}

/// A node built from another node's fields without the required-field checks:
/// C reads the union of whatever node it is given (in the error pass an
/// `invalid_*` rule without an action yields the dummy `Name` where a statement
/// is expected), so it never fails there.
fn rebuild(p: &mut Parser, kind: Kind, args: Vec<R>, loc: Loc) -> R {
    let specs = kind.fields();
    let fields = specs
        .iter()
        .zip(args.into_iter().chain(std::iter::repeat(None)))
        .map(|(spec, a)| match a {
            Some(v) => crate::pegen::to_field(&v, spec.ty),
            None if spec.seq => F::Seq(Vec::new()),
            None => F::Null,
        })
        .collect();
    Some(V::Node(p.ast.push(crate::ast::Node { kind, fields, loc })))
}

/// `_PyPegen_function_def_decorators`.
pub fn function_def_decorators(p: &mut Parser, decorators: R, function_def: R) -> R {
    let k = kind(p, &function_def)?;
    let loc = loc_of(p, &function_def);
    if k != Kind::FunctionDef && k != Kind::AsyncFunctionDef {
        // C reads `v.FunctionDef` of another kind: only the first field lines up.
        let first = p
            .ast
            .node(node_id(&function_def)?)
            .fields
            .first()
            .and_then(f_to_v);
        return rebuild(
            p,
            Kind::FunctionDef,
            vec![first, None, None, decorators],
            loc,
        );
    }
    let f = |name: &str| field(p, &function_def, name);
    let args = vec![
        f("name"),
        f("args"),
        f("body"),
        decorators,
        f("returns"),
        f("type_comment"),
        f("type_params"),
    ];
    p.mk(k, args, loc)
}

/// `_PyPegen_class_def_decorators`.
pub fn class_def_decorators(p: &mut Parser, decorators: R, class_def: R) -> R {
    let loc = loc_of(p, &class_def);
    if kind(p, &class_def)? != Kind::ClassDef {
        let first = p
            .ast
            .node(node_id(&class_def)?)
            .fields
            .first()
            .and_then(f_to_v);
        return rebuild(
            p,
            Kind::ClassDef,
            vec![first, None, None, None, decorators],
            loc,
        );
    }
    let f = |name: &str| field(p, &class_def, name);
    let args = vec![
        f("name"),
        f("bases"),
        f("keywords"),
        f("body"),
        decorators,
        f("type_params"),
    ];
    p.mk(Kind::ClassDef, args, loc)
}

/// `_PyPegen_keyword_or_starred`.
pub fn keyword_or_starred(_p: &mut Parser, element: R, is_keyword: R) -> R {
    Some(V::Aux(Rc::new(Aux::KeywordOrStarred(
        element,
        truthy(&is_keyword),
    ))))
}

fn keyword_or_starred_parts(s: &R, keywords: bool) -> Vec<V> {
    seq_of(s)
        .iter()
        .filter_map(|v| match v {
            V::Aux(a) => match a.as_ref() {
                Aux::KeywordOrStarred(e, k) if *k == keywords => Some(e.clone().unwrap_or(V::Null)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// `_PyPegen_seq_extract_starred_exprs`.
pub fn seq_extract_starred_exprs(_p: &mut Parser, kwargs: R) -> R {
    let items = keyword_or_starred_parts(&kwargs, false);
    if items.is_empty() {
        return None;
    }
    seq(items)
}

/// `_PyPegen_seq_delete_starred_exprs`.
pub fn seq_delete_starred_exprs(_p: &mut Parser, kwargs: R) -> R {
    let items = keyword_or_starred_parts(&kwargs, true);
    if items.is_empty() {
        return None;
    }
    seq(items)
}

fn is_complex(p: &Parser, e: &R) -> bool {
    matches!(field(p, e, "value"), Some(V::Const(Const::Complex(_))))
}

/// `_PyPegen_ensure_imaginary`.
pub fn ensure_imaginary(p: &mut Parser, exp: R) -> R {
    if kind(p, &exp) != Some(Kind::Constant) || !is_complex(p, &exp) {
        return raise_syntax_error_known_location(
            p,
            exp,
            "imaginary number required in complex literal",
            vec![],
        );
    }
    exp
}

/// `_PyPegen_ensure_real`.
pub fn ensure_real(p: &mut Parser, exp: R) -> R {
    if kind(p, &exp) != Some(Kind::Constant) || is_complex(p, &exp) {
        return raise_syntax_error_known_location(
            p,
            exp,
            "real number required in complex literal",
            vec![],
        );
    }
    exp
}

/// `_PyPegen_make_module` (no type comments: `type_comments=False`).
pub fn make_module(p: &mut Parser, a: R) -> R {
    p.mk(Kind::Module, vec![a, None], Loc::default())
}

/// `_PyPegen_add_type_comment_to_arg`.
pub fn add_type_comment_to_arg(p: &mut Parser, a: R, tc: R) -> R {
    if tc.is_none() {
        return a;
    }
    let tco = new_type_comment(p, tc);
    let loc = loc_of(p, &a);
    let (arg, ann) = (field(p, &a, "arg"), field(p, &a, "annotation"));
    p.mk(Kind::Arg, vec![arg, ann, tco], loc)
}

/// `_PyPegen_check_barry_as_flufl`: 0 when the `!=`/`<>` token is accepted.
pub fn check_barry_as_flufl(p: &mut Parser, t: R) -> R {
    let Some(V::Tok(i)) = t else {
        return Some(V::Int(0));
    };
    debug_assert_eq!(p.toks[i].ty, NOTEQUAL);
    let text = p.tok_bytes(i).to_vec();
    if p.barry_as_bdfl && text != b"<>" {
        raise_syntax_error(p, "with Barry as BDFL, use '<>' instead of '!='", vec![]);
        return Some(V::Int(-1));
    }
    if !p.barry_as_bdfl {
        return Some(V::Int(i64::from(text != b"!=")));
    }
    Some(V::Int(0))
}

/// `_PyPegen_check_legacy_stmt`.
pub fn check_legacy_stmt(p: &mut Parser, name: R) -> R {
    if kind(p, &name) != Some(Kind::Name) {
        return Some(V::Int(0));
    }
    let id = ident_of(&field(p, &name, "id"));
    let r = id.is_some_and(|s| &*s == "print" || &*s == "exec");
    Some(V::Int(i64::from(r)))
}

fn result_meta(result: R, metadata: Option<PyStr>) -> R {
    Some(V::Aux(Rc::new(Aux::ResultMeta(result, metadata))))
}

/// `_PyPegen_check_fstring_conversion`.
pub fn check_fstring_conversion(p: &mut Parser, conv_token: R, conv: R) -> R {
    let Some(V::Tok(ti)) = conv_token else {
        return None;
    };
    let t = p.toks[ti].clone();
    let cl = loc_of(p, &conv);
    let prefix = Some(V::Int(i64::from(p.lx.string_prefix() as u32)));
    if t.lineno != cl.lineno || t.end_col_offset != cl.col_offset {
        return raise_syntax_error_known_range(
            p,
            conv_token,
            conv,
            "%c-string: conversion type must come right after the exclamation mark",
            vec![prefix],
        );
    }
    let id = ident_of(&field(p, &conv, "id")).unwrap_or_else(|| "".into());
    let first = id.chars().next();
    if id.chars().count() > 1 || !matches!(first, Some('s' | 'r' | 'a')) {
        raise_syntax_error_known_location(
            p,
            conv,
            "%c-string: invalid conversion character %R: expected 's', 'r', or 'a'",
            vec![prefix, Some(V::Ident(id))],
        );
        return None;
    }
    result_meta(conv, t.metadata)
}

/// `_PyPegen_setup_full_format_spec`.
pub fn setup_full_format_spec(p: &mut Parser, colon: R, spec: R, loc: Loc) -> R {
    spec.as_ref()?;
    let items: Vec<V> = seq_of(&spec)
        .into_iter()
        .filter(|v| !is_empty_str_constant(p, &opt(v)))
        .collect();
    let n = items.len();
    let only_constant = n == 1 && kind(p, &opt(&items[0])) == Some(Kind::Constant);
    let res = if n == 0 || only_constant {
        p.mk(Kind::JoinedStr, vec![seq(items)], loc)
    } else {
        concatenate_strings(p, seq(items), loc)
    }?;
    let meta = match colon {
        Some(V::Tok(i)) => p.toks[i].metadata.clone(),
        _ => None,
    };
    result_meta(Some(res), meta)
}

/// `_PyPegen_get_expr_name`.
pub fn get_expr_name(p: &mut Parser, e: R) -> R {
    let k = kind(p, &e)?;
    let name = match k {
        Kind::Attribute => "attribute",
        Kind::Subscript => "subscript",
        Kind::Starred => "starred",
        Kind::Name => "name",
        Kind::List => "list",
        Kind::Tuple => "tuple",
        Kind::Lambda => "lambda",
        Kind::Call => "function call",
        Kind::BoolOp | Kind::BinOp | Kind::UnaryOp => "expression",
        Kind::GeneratorExp => "generator expression",
        Kind::Yield | Kind::YieldFrom => "yield expression",
        Kind::Await => "await expression",
        Kind::ListComp => "list comprehension",
        Kind::SetComp => "set comprehension",
        Kind::DictComp => "dict comprehension",
        Kind::Dict => "dict literal",
        Kind::Set => "set display",
        Kind::JoinedStr | Kind::FormattedValue => "f-string expression",
        Kind::TemplateStr | Kind::Interpolation => "t-string expression",
        Kind::Constant => match field(p, &e, "value") {
            Some(V::Const(Const::None)) => "None",
            Some(V::Const(Const::False)) => "False",
            Some(V::Const(Const::True)) => "True",
            Some(V::Const(Const::Ellipsis)) => "ellipsis",
            _ => "literal",
        },
        Kind::Compare => "comparison",
        Kind::IfExp => "conditional expression",
        Kind::NamedExpr => "named expression",
        _ => {
            let line = loc_of(p, &e).lineno;
            p.lx.err = Some(PyErr::System(format!(
                "unexpected expression in assignment {} (line {line})",
                k as usize
            )));
            return None;
        }
    };
    Some(V::Str(name.into()))
}

/// `_PyPegen_get_last_comprehension_item`.
pub fn get_last_comprehension_item(p: &mut Parser, comprehension: R) -> R {
    let ifs = seq_of(&field(p, &comprehension, "ifs"));
    if ifs.is_empty() {
        return field(p, &comprehension, "iter");
    }
    ifs.last().and_then(opt)
}

/// `_PyPegen_collect_call_seqs`.
pub fn collect_call_seqs(p: &mut Parser, a: R, b: R, loc: Loc) -> R {
    let dummy = dummy_name(p);
    if b.is_none() {
        return p.mk(Kind::Call, vec![dummy, a, None], loc);
    }
    let starreds = seq_extract_starred_exprs(p, b.clone());
    let keywords = seq_delete_starred_exprs(p, b);
    let mut args = seq_of(&a);
    args.extend(seq_of(&starreds));
    p.mk(Kind::Call, vec![dummy, seq(args), keywords], loc)
}

/// `_PyPegen_arguments_parsing_error`.
pub fn arguments_parsing_error(p: &mut Parser, e: R) -> R {
    let unpacking = seq_of(&field(p, &e, "keywords"))
        .iter()
        .any(|k| field(p, &opt(k), "arg").is_none());
    let msg = if unpacking {
        "positional argument follows keyword argument unpacking"
    } else {
        "positional argument follows keyword argument"
    };
    raise_syntax_error(p, msg, vec![])
}

/// `_PyPegen_nonparen_genexp_in_call`.
pub fn nonparen_genexp_in_call(p: &mut Parser, args: R, comprehensions: R) -> R {
    let a = seq_of(&field(p, &args, "args"));
    if a.len() <= 1 {
        return None;
    }
    let last = last_item(p, comprehensions);
    let end = get_last_comprehension_item(p, last);
    raise_syntax_error_known_range(
        p,
        opt(&a[a.len() - 1]),
        end,
        "Generator expression must be parenthesized",
        vec![],
    )
}

/// `_PyPegen_tokens_are_adjacent`.
pub fn tokens_are_adjacent(p: &mut Parser, a: R, b: R) -> R {
    let (_, _, ael, aec) = p.span(&a);
    let (bl, bc, _, _) = p.span(&b);
    Some(V::Int(i64::from(ael == bl && aec == bc)))
}

/// `_PyPegen_interactive_exit` (interactive input only; never reached).
pub fn interactive_exit(_p: &mut Parser) -> R {
    None
}

/// `_PyPegen_register_stmts`.
pub fn register_stmts(p: &mut Parser, stmts: R) -> R {
    if !p.call_invalid_rules {
        return stmts;
    }
    let items = seq_of(&stmts);
    let Some(last) = items.last() else {
        return stmts;
    };
    let l = loc_of(p, &opt(last));
    if p.last_stmt_location.lineno > l.lineno {
        return stmts;
    }
    p.last_stmt_location = l;
    stmts
}

/// `_PyPegen_checked_future_import`.
pub fn checked_future_import(p: &mut Parser, module: R, names: R, level: R, loc: Loc) -> R {
    if int_of(&level) == 0 && ident_of(&module).is_some_and(|m| &*m == "__future__") {
        for alias in seq_of(&names) {
            if ident_of(&field(p, &opt(&alias), "name")).is_some_and(|n| &*n == "barry_as_FLUFL") {
                p.barry_as_bdfl = true;
                p.lx.barry_as_bdfl = true;
            }
        }
    }
    p.mk(Kind::ImportFrom, vec![module, names, level], loc)
}

// ------------------------------------------------------------------ strings

fn raise_decode_error(p: &mut Parser, e: DecodeError, at: Option<R>) {
    let (kind, msg) = match e {
        DecodeError::Unicode(m) => ("unicode error", m),
        DecodeError::Value(m) => ("value error", m),
        DecodeError::Raised => return,
    };
    let text = Some(V::Str(msg.into()));
    let kindv = Some(V::Str(kind.into()));
    match at {
        Some(a) => {
            raise_syntax_error_known_location(p, a, "(%s) %U", vec![kindv, text]);
        }
        None => {
            raise_syntax_error(p, "(%s) %U", vec![kindv, text]);
        }
    }
}

fn str_constant(p: &mut Parser, value: PyStr, kind: R, loc: Loc) -> R {
    p.mk(
        Kind::Constant,
        vec![Some(V::Const(Const::Str(value))), kind],
        loc,
    )
}

/// `_PyPegen_decode_fstring_part`.
fn decode_fstring_part(p: &mut Parser, is_raw: bool, constant: R, tok: R) -> R {
    let value = const_str(p, &constant)?;
    let bstr = value.to_utf8_surrogatepass();
    let len = if bstr == b"{{" || bstr == b"}}" {
        1
    } else {
        bstr.len()
    };
    let is_raw = is_raw || !bstr.contains(&b'\\');
    let t = match tok {
        Some(V::Tok(i)) => Some(i),
        _ => None,
    };
    match strings::decode_string(p, is_raw, &bstr[..len], t) {
        Ok(s) => {
            let loc = loc_of(p, &constant);
            str_constant(p, s, None, loc)
        }
        Err(e) => {
            raise_decode_error(p, e, Some(constant));
            None
        }
    }
}

fn resized_exprs(p: &mut Parser, a: &R, raw: R, b: R, tstring: bool) -> R {
    let Some(V::Tok(ai)) = a else { return None };
    let is_raw = p.tok_bytes(*ai).iter().any(|&c| c == b'r' || c == b'R');
    let mut out = Vec::new();
    for item in seq_of(&raw) {
        let item = opt(&item);
        if kind(p, &item) == Some(Kind::JoinedStr) {
            let values = seq_of(&field(p, &item, "values"));
            if values.len() != 2 {
                let line = loc_of(p, &item).lineno;
                p.lx.err = Some(PyErr::System(if tstring {
                    format!(
                        "unexpected TemplateStr node without debug data in t-string at line {line}"
                    )
                } else {
                    format!(
                        "unexpected JoinedStr node without debug data in f-string at line {line}"
                    )
                }));
                return None;
            }
            out.extend(values);
            continue;
        }
        let mut item = item;
        if kind(p, &item) == Some(Kind::Constant) {
            item = decode_fstring_part(p, is_raw, item, b.clone());
            item.as_ref()?;
            if is_empty_str_constant(p, &item) {
                continue;
            }
        }
        out.push(item.unwrap_or(V::Null));
    }
    seq(out)
}

/// `_PyPegen_template_str`.
pub fn template_str(p: &mut Parser, a: R, raw: R, b: R) -> R {
    let exprs = resized_exprs(p, &a, raw, b.clone(), true)?;
    let (l, c, _, _) = p.span(&a);
    let (_, _, el, ec) = p.span(&b);
    let loc = Loc {
        lineno: l as i32,
        col_offset: c as i32,
        end_lineno: el as i32,
        end_col_offset: ec as i32,
    };
    p.mk(Kind::TemplateStr, vec![Some(exprs)], loc)
}

/// `_PyPegen_joined_str`.
pub fn joined_str(p: &mut Parser, a: R, raw: R, b: R) -> R {
    let exprs = resized_exprs(p, &a, raw, b.clone(), false)?;
    let (l, c, _, _) = p.span(&a);
    let (_, _, el, ec) = p.span(&b);
    let loc = Loc {
        lineno: l as i32,
        col_offset: c as i32,
        end_lineno: el as i32,
        end_col_offset: ec as i32,
    };
    p.mk(Kind::JoinedStr, vec![Some(exprs)], loc)
}

/// `_PyPegen_decoded_constant_from_token`.
pub fn decoded_constant_from_token(p: &mut Parser, tok: R) -> R {
    let Some(V::Tok(i)) = tok else { return None };
    let is_raw = p.lx.current_mode_raw().unwrap_or(false);
    let bytes = p.tok_bytes(i).to_vec();
    match strings::decode_string(p, is_raw, &bytes, Some(i)) {
        Ok(s) => {
            let loc = p.tok_loc(i);
            str_constant(p, s, None, loc)
        }
        // The decode error is not turned into a SyntaxError here: it escapes
        // `ast.parse` as it is (`UnicodeDecodeError`).
        Err(DecodeError::Unicode(m)) => {
            p.lx.err = Some(PyErr::UnicodeDecode(m));
            None
        }
        Err(DecodeError::Value(m)) => {
            p.lx.err = Some(PyErr::Value(m));
            None
        }
        Err(DecodeError::Raised) => None,
    }
}

/// `_PyPegen_constant_from_token`.
pub fn constant_from_token(p: &mut Parser, tok: R) -> R {
    let Some(V::Tok(i)) = tok else { return None };
    let s = PyStr::from_text(&String::from_utf8_lossy(p.tok_bytes(i)));
    let loc = p.tok_loc(i);
    str_constant(p, s, None, loc)
}

/// `_PyPegen_constant_from_string`.
pub fn constant_from_string(p: &mut Parser, tok: R) -> R {
    let Some(V::Tok(i)) = tok else { return None };
    let value = match strings::parse_string(p, i) {
        Ok(v) => v,
        Err(e) => {
            raise_decode_error(p, e, None);
            return None;
        }
    };
    let kind = if p.tok_bytes(i).first() == Some(&b'u') {
        Some(V::Str("u".into()))
    } else {
        None
    };
    let loc = p.tok_loc(i);
    p.mk(Kind::Constant, vec![Some(V::Const(value)), kind], loc)
}

fn conversion_value(p: &Parser, debug: &R, conversion: &R, format: &R) -> i64 {
    if let Some(Aux::ResultMeta(result, _)) = aux(conversion) {
        let id = ident_of(&field(p, result, "id")).unwrap_or_else(|| "".into());
        return id.chars().next().map_or(-1, |c| i64::from(c as u32));
    }
    if debug.is_some() && format.is_none() {
        return i64::from(b'r');
    }
    -1
}

fn meta_parts(r: &R) -> (R, Option<PyStr>) {
    match aux(r) {
        Some(Aux::ResultMeta(res, meta)) => (res.clone(), meta.clone()),
        _ => (None, None),
    }
}

/// The debug-text location and metadata of `_PyPegen_formatted_value` and
/// `_PyPegen_interpolation`.
fn debug_info(
    p: &Parser,
    conversion: &R,
    format: &R,
    closing_brace: &R,
    loc: Loc,
) -> (i32, i32, Option<PyStr>) {
    if conversion.is_some() {
        let (res, meta) = meta_parts(conversion);
        let l = loc_of(p, &res);
        (l.lineno, l.col_offset, meta)
    } else if format.is_some() {
        let (res, meta) = meta_parts(format);
        let l = loc_of(p, &res);
        (l.lineno, l.col_offset + 1, meta)
    } else {
        let meta = match closing_brace {
            Some(V::Tok(i)) => p.toks[*i].metadata.clone(),
            _ => None,
        };
        (loc.end_lineno, loc.end_col_offset, meta)
    }
}

fn wrap_debug(
    p: &mut Parser,
    value: R,
    debug_meta: Option<PyStr>,
    loc: Loc,
    end_line: i32,
    end_offset: i32,
) -> R {
    let text_loc = Loc {
        lineno: loc.lineno,
        col_offset: loc.col_offset + 1,
        end_lineno: end_line,
        end_col_offset: end_offset - 1,
    };
    let text = p.mk(
        Kind::Constant,
        vec![debug_meta.map(|m| V::Const(Const::Str(m))), None],
        text_loc,
    )?;
    let jloc = Loc {
        lineno: loc.lineno,
        col_offset: loc.col_offset,
        end_lineno: end_line,
        end_col_offset: end_offset,
    };
    p.mk(Kind::JoinedStr, vec![seq(vec![text, value?])], jloc)
}

/// `_strip_interpolation_debug_expr`.
fn strip_interpolation_debug_expr(s: &PyStr) -> PyStr {
    let cps = &s.0;
    let mut len = cps.len();
    while len > 0 {
        let mut has_newline = false;
        while len > 0 {
            let c = cps[len - 1];
            if !char::from_u32(c).is_some_and(char::is_whitespace) && !is_py_whitespace(c) {
                break;
            }
            if c == u32::from(b'\r') || c == u32::from(b'\n') {
                has_newline = true;
            }
            len -= 1;
        }
        if !has_newline || len == 0 || cps[len - 1] != u32::from(b'\\') {
            break;
        }
        len -= 1;
    }
    if len == 0 || cps[len - 1] != u32::from(b'=') {
        return s.clone();
    }
    PyStr::from_cps(cps[..len - 1].to_vec())
}

/// `_PyUnicode_IsWhitespace` for the characters Rust's `is_whitespace` differs on.
fn is_py_whitespace(c: u32) -> bool {
    matches!(c, 0x1C..=0x1F)
}

/// `_PyPegen_interpolation`.
#[allow(clippy::too_many_arguments)]
pub fn interpolation(
    p: &mut Parser,
    expression: R,
    debug: R,
    conversion: R,
    format: R,
    closing_brace: R,
    loc: Loc,
) -> R {
    let conv = conversion_value(p, &debug, &conversion, &format);
    let (end_line, end_offset, meta) = debug_info(p, &conversion, &format, &closing_brace, loc);
    let exprstr = meta.clone().unwrap_or_default();
    let final_exprstr = if debug.is_some() {
        strip_interpolation_debug_expr(&exprstr)
    } else {
        exprstr
    };
    let fmt = meta_parts(&format).0;
    let interp = p.mk(
        Kind::Interpolation,
        vec![
            expression,
            Some(V::PStr(final_exprstr)),
            Some(V::Int(conv)),
            fmt,
        ],
        loc,
    );
    if interp.is_none() || debug.is_none() {
        return interp;
    }
    wrap_debug(p, interp, meta, loc, end_line, end_offset)
}

/// `_PyPegen_formatted_value`.
#[allow(clippy::too_many_arguments)]
pub fn formatted_value(
    p: &mut Parser,
    expression: R,
    debug: R,
    conversion: R,
    format: R,
    closing_brace: R,
    loc: Loc,
) -> R {
    let conv = conversion_value(p, &debug, &conversion, &format);
    let fmt = meta_parts(&format).0;
    let fv = p.mk(
        Kind::FormattedValue,
        vec![expression, Some(V::Int(conv)), fmt],
        loc,
    );
    if fv.is_none() || debug.is_none() {
        return fv;
    }
    let (end_line, end_offset, meta) = debug_info(p, &conversion, &format, &closing_brace, loc);
    wrap_debug(p, fv, meta, loc, end_line, end_offset)
}

fn concat_strs(p: &Parser, items: &[R]) -> PyStr {
    let mut cps: Vec<u32> = Vec::new();
    for it in items {
        if let Some(s) = const_str(p, it) {
            cps.extend_from_slice(&s.0);
        }
    }
    PyStr::from_cps(cps)
}

/// `_build_concatenated_str`.
fn build_concatenated_str(p: &mut Parser, strings: &R) -> Option<Vec<V>> {
    let mut flattened: Vec<R> = Vec::new();
    for elem in seq_of(strings) {
        let elem = opt(&elem);
        match kind(p, &elem) {
            Some(Kind::JoinedStr) | Some(Kind::TemplateStr) => {
                for v in seq_of(&field(p, &elem, "values")) {
                    if matches!(v, V::Null) {
                        return None;
                    }
                    flattened.push(opt(&v));
                }
            }
            _ => flattened.push(elem),
        }
    }
    let mut values = Vec::new();
    let mut i = 0;
    while i < flattened.len() {
        let mut elem = flattened[i].clone();
        if kind(p, &elem) == Some(Kind::Constant) {
            if i + 1 < flattened.len() && kind(p, &flattened[i + 1]) == Some(Kind::Constant) {
                let first = elem.clone();
                let mut last = elem.clone();
                let mut j = i;
                while j < flattened.len() && kind(p, &flattened[j]) == Some(Kind::Constant) {
                    last = flattened[j].clone();
                    j += 1;
                }
                let joined = concat_strs(p, &flattened[i..j]);
                i = j - 1;
                let k = field(p, &first, "kind");
                let (fl, ll) = (loc_of(p, &first), loc_of(p, &last));
                let loc = Loc {
                    lineno: fl.lineno,
                    col_offset: fl.col_offset,
                    end_lineno: ll.end_lineno,
                    end_col_offset: ll.end_col_offset,
                };
                elem = str_constant(p, joined, k, loc);
                elem.as_ref()?;
            }
            if is_empty_str_constant(p, &elem) {
                i += 1;
                continue;
            }
        }
        values.push(elem.unwrap_or(V::Null));
        i += 1;
    }
    Some(values)
}

/// `_PyPegen_concatenate_tstrings`.
pub fn concatenate_tstrings(p: &mut Parser, strings: R, loc: Loc) -> R {
    let values = build_concatenated_str(p, &strings)?;
    p.mk(Kind::TemplateStr, vec![seq(values)], loc)
}

/// `_PyPegen_concatenate_strings`.
pub fn concatenate_strings(p: &mut Parser, strings: R, loc: Loc) -> R {
    let items = seq_of(&strings);
    let (mut f_string_found, mut unicode_found, mut bytes_found) = (false, false, false);
    for elem in &items {
        let e = opt(elem);
        match kind(p, &e) {
            Some(Kind::Constant) => {
                if matches!(field(p, &e, "value"), Some(V::Const(Const::Bytes(_)))) {
                    bytes_found = true;
                } else {
                    unicode_found = true;
                }
            }
            _ => f_string_found = true,
        }
    }
    if (unicode_found || f_string_found) && bytes_found {
        return raise_syntax_error(p, "cannot mix bytes and nonbytes literals", vec![]);
    }
    if !f_string_found {
        if items.len() == 1 {
            return opt(&items[0]);
        }
        let first = opt(&items[0]);
        let k = field(p, &first, "kind");
        if bytes_found {
            let mut out: Vec<u8> = Vec::new();
            for elem in &items {
                if let Some(V::Const(Const::Bytes(b))) = field(p, &opt(elem), "value") {
                    out.extend_from_slice(&b);
                }
            }
            return p.mk(
                Kind::Constant,
                vec![Some(V::Const(Const::Bytes(out.into()))), k],
                loc,
            );
        }
        let all: Vec<R> = items.iter().map(opt).collect();
        let joined = concat_strs(p, &all);
        return str_constant(p, joined, k, loc);
    }
    let values = build_concatenated_str(p, &strings)?;
    p.mk(Kind::JoinedStr, vec![seq(values)], loc)
}
