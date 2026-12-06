//! The parser runtime: a port of `Parser/pegen.c` and the error helpers of
//! `Parser/pegen_errors.c`, which the generated rules (`generated/parser.rs`)
//! call. The generated code and the action helpers (`actions.rs`) handle every
//! value as a [`V`], the dynamic stand-in for the C pointers (`expr_ty`,
//! `asdl_seq *`, `Token *`, `void *`, ...); `None` is C's `NULL`.

use std::rc::Rc;
use std::sync::Arc;

use crate::ast::{Ast, Const, Kind, Loc, Node, NodeId, PyStr, Ty, F};
use crate::errors::{PyErr, SyntaxError, SyntaxErrorClass};
use crate::generated::parser::{KEYWORD_LISTS, SOFT_KEYWORDS};
use crate::generated::tokens::{DEDENT, ENDMARKER, ERRORTOKEN, NAME, NEWLINE, NUMBER, STRING};
use crate::lexer::{Done, Lexer};
use crate::unicode;

/// The parser depth limit (`MAXSTACK` of `Parser/parser.c`).
pub const MAXSTACK: i32 = 6000;
/// `CURRENT_POS` of `pegen.h`.
pub const CURRENT_POS: i64 = -5;

/// A rule or helper result: `None` is `NULL`.
pub type R = Option<V>;

/// A value the generated parser and the action helpers pass around.
#[derive(Clone, Debug)]
pub enum V {
    /// An AST node (`expr_ty`, `stmt_ty`, `arg_ty`, ...).
    Node(NodeId),
    /// A parser token (`Token *`), by index.
    Tok(usize),
    /// An `asdl_seq *`.
    Seq(Rc<Vec<V>>),
    /// A `NULL` element of a sequence (a `Dict` key for `**d`).
    Null,
    /// An enum value of a simple sum (`Load`, `Add`, `Eq`, ...) or an `X_kind`
    /// constant.
    Simple(Kind),
    /// A C integer.
    Int(i64),
    /// A C string.
    Str(Arc<str>),
    /// An `identifier`.
    Ident(Arc<str>),
    /// A `str` object (token metadata, type comments).
    PStr(PyStr),
    /// A `constant` (`Py_None`, `Py_True`, ...).
    Const(Const),
    /// One of the helper structs of `pegen.h`.
    Aux(Rc<Aux>),
}

/// The helper structs of `pegen.h`.
#[derive(Debug)]
pub enum Aux {
    /// `CmpopExprPair`.
    CmpopExpr(Kind, R),
    /// `KeyValuePair`.
    KeyValue(R, R),
    /// `KeyPatternPair`.
    KeyPattern(R, R),
    /// `NameDefaultPair`.
    NameDefault(R, R),
    /// `SlashWithDefault`.
    SlashWithDefault(R, R),
    /// `StarEtc`.
    StarEtc(R, R, R),
    /// `AugOperator`.
    AugOp(Kind),
    /// `KeywordOrStarred`.
    KeywordOrStarred(R, bool),
    /// `ResultTokenWithMetadata`.
    ResultMeta(R, Option<PyStr>),
}

/// A memo entry of a token (`Memo`).
#[derive(Clone, Debug)]
pub struct Memo {
    ty: i32,
    node: R,
    mark: usize,
}

/// A parser token (`Token` of `pegen.h`).
#[derive(Clone, Debug)]
pub struct PToken {
    /// The type (keywords have their own numbers).
    pub ty: i32,
    /// Byte range of the text in the lexer's source.
    pub start: usize,
    /// End of the text.
    pub end: usize,
    /// Bracket level.
    pub level: i32,
    /// First line.
    pub lineno: i32,
    /// Byte column of the start, -1 when unknown.
    pub col_offset: i32,
    /// Last line.
    pub end_lineno: i32,
    /// Byte column of the end, -1 when unknown.
    pub end_col_offset: i32,
    /// The f-string metadata.
    pub metadata: Option<PyStr>,
    memo: Vec<Memo>,
}

/// Options `ast.parse` takes from the interpreter's configuration.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// `sys.get_int_max_str_digits()`; 0 disables the limit. Python's default is 4300.
    pub int_max_str_digits: i64,
    /// Turn SyntaxWarnings into SyntaxErrors (a `-W error` filter).
    pub warnings_as_errors: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            int_max_str_digits: 4300,
            warnings_as_errors: false,
        }
    }
}

/// The parser state (`Parser` of `pegen.h`).
pub struct Parser {
    /// The tokenizer; its `err` is the pending exception.
    pub lx: Lexer,
    /// The tokens read so far (`p->tokens`, `p->fill` is the length).
    pub toks: Vec<PToken>,
    /// The current position (`p->mark`).
    pub mark: usize,
    /// The rule-call depth (`p->level`).
    pub level: i32,
    /// `p->error_indicator`.
    pub error_indicator: bool,
    /// `p->call_invalid_rules`: the second pass.
    pub call_invalid_rules: bool,
    /// The AST built so far.
    pub ast: Ast,
    /// `p->flags & PyPARSE_BARRY_AS_BDFL`.
    pub barry_as_bdfl: bool,
    /// `p->feature_version`.
    pub feature_version: i32,
    /// `p->known_err_token`.
    pub known_err_token: Option<usize>,
    /// `p->last_stmt_location`.
    pub last_stmt_location: Loc,
    /// See [`Options::int_max_str_digits`].
    pub int_max_str_digits: i64,
    /// The node `_PyPegen_dummy_name` returns.
    pub dummy: NodeId,
    /// The deepest rule-call depth reached (`p->level`'s peak), for measuring how
    /// far inputs are from `MAXSTACK`.
    pub peak_level: i32,
}

fn ascii_eq(a: &[u8], b: &str) -> bool {
    a == b.as_bytes()
}

impl Parser {
    /// `_PyPegen_Parser_New` over `_PyTokenizer_FromUTF8`, for `Py_file_input`.
    pub fn new(source: &str, filename: &str, opts: Options) -> Parser {
        let mut lx = Lexer::new(source, filename);
        lx.warnings_as_errors = opts.warnings_as_errors;
        let mut ast = Ast::default();
        let dummy = ast.push(Node {
            kind: Kind::Name,
            fields: vec![F::Ident("".into()), F::Simple(Kind::Load)],
            loc: Loc {
                lineno: 1,
                col_offset: 0,
                end_lineno: 1,
                end_col_offset: 0,
            },
        });
        Parser {
            lx,
            toks: Vec::new(),
            mark: 0,
            level: 0,
            error_indicator: false,
            call_invalid_rules: false,
            ast,
            barry_as_bdfl: false,
            feature_version: 14,
            known_err_token: None,
            last_stmt_location: Loc::default(),
            int_max_str_digits: opts.int_max_str_digits,
            dummy,
            peak_level: 0,
        }
    }

    /// `PyErr_Occurred()`.
    pub fn err_occurred(&self) -> bool {
        self.lx.err.is_some()
    }

    /// `p->fill`.
    pub fn fill(&self) -> usize {
        self.toks.len()
    }

    /// The text of a token.
    pub fn tok_bytes(&self, i: usize) -> &[u8] {
        let t = &self.toks[i];
        &self.lx.source()[t.start..t.end]
    }

    // ---------------------------------------------------------- tokens

    fn keyword_or_name_type(&self, start: usize, col: i32, end_col: i32) -> i32 {
        let name_len = (end_col - col) as usize;
        if name_len >= KEYWORD_LISTS.len() {
            return NAME;
        }
        let text = &self.lx.source()[start..];
        for (word, ty) in KEYWORD_LISTS[name_len] {
            if text.len() >= name_len && &text[..name_len] == word.as_bytes() {
                return *ty;
            }
        }
        NAME
    }

    /// `_PyPegen_fill_token`: false on error (the caller sets the indicator).
    pub fn fill_token(&mut self) -> bool {
        let t = self.lx.next_token();
        let (start, end) = match (t.start, t.end) {
            (Some(s), Some(e)) => (s, e),
            _ => (0, 0),
        };
        let ty = if t.kind == NAME {
            self.keyword_or_name_type(start, t.col_offset, t.end_col_offset)
        } else {
            t.kind
        };
        self.toks.push(PToken {
            ty,
            start,
            end,
            level: t.level,
            lineno: t.lineno,
            col_offset: t.col_offset,
            end_lineno: t.end_lineno,
            end_col_offset: t.end_col_offset,
            metadata: t.metadata.as_deref().map(PyStr::from_text),
            memo: Vec::new(),
        });
        if t.kind == ERRORTOKEN {
            self.tokenizer_error();
            return false;
        }
        true
    }

    fn ensure_token(&mut self) -> bool {
        if self.mark == self.fill() && !self.fill_token() {
            self.error_indicator = true;
            return false;
        }
        true
    }

    /// `_PyPegen_is_memoized`: `Some(result)` when the rule's result at the
    /// current position is known (or the token could not be read).
    pub fn is_memoized(&mut self, ty: i32) -> Option<R> {
        if self.mark == self.fill() && !self.fill_token() {
            self.error_indicator = true;
            return Some(None);
        }
        let m = self.toks[self.mark]
            .memo
            .iter()
            .rev()
            .find(|m| m.ty == ty)
            .cloned()?;
        self.mark = m.mark;
        Some(m.node)
    }

    /// Drop every memo (the error pass starts afresh).
    pub fn clear_memos(&mut self) {
        for t in &mut self.toks {
            t.memo.clear();
        }
    }

    /// `_PyPegen_insert_memo`.
    pub fn insert_memo(&mut self, mark: usize, ty: i32, node: R) {
        let m = Memo {
            ty,
            node,
            mark: self.mark,
        };
        self.toks[mark].memo.push(m);
    }

    /// `_PyPegen_update_memo`.
    pub fn update_memo(&mut self, mark: usize, ty: i32, node: R) {
        let cur = self.mark;
        if let Some(m) = self.toks[mark].memo.iter_mut().rev().find(|m| m.ty == ty) {
            m.node = node;
            m.mark = cur;
            return;
        }
        self.insert_memo(mark, ty, node);
    }

    /// `_PyPegen_expect_token`.
    pub fn expect_token(&mut self, ty: i32) -> R {
        if !self.ensure_token() {
            return None;
        }
        if self.toks[self.mark].ty != ty {
            return None;
        }
        self.mark += 1;
        Some(V::Tok(self.mark - 1))
    }

    /// `_PyPegen_expect_forced_result`.
    pub fn expect_forced_result(&mut self, result: R, expected: &str) -> R {
        if self.error_indicator {
            return None;
        }
        if result.is_none() {
            self.raise_error(
                SyntaxErrorClass::SyntaxError,
                false,
                format!("expected ({expected})"),
            );
            return None;
        }
        result
    }

    /// `_PyPegen_expect_forced_token`.
    pub fn expect_forced_token(&mut self, ty: i32, expected: &str) -> R {
        if self.error_indicator {
            return None;
        }
        if !self.ensure_token() {
            return None;
        }
        if self.toks[self.mark].ty != ty {
            let t = self.mark;
            self.raise_known_location_of(&Some(V::Tok(t)), format!("expected '{expected}'"));
            return None;
        }
        self.mark += 1;
        Some(V::Tok(self.mark - 1))
    }

    /// `_PyPegen_expect_soft_keyword`.
    pub fn expect_soft_keyword(&mut self, keyword: &str) -> R {
        if !self.ensure_token() {
            return None;
        }
        if self.toks[self.mark].ty != NAME || !ascii_eq(self.tok_bytes(self.mark), keyword) {
            return None;
        }
        self.name_token()
    }

    /// `_PyPegen_get_last_nonnwhitespace_token`.
    pub fn last_nonwhitespace_token(&self) -> Option<usize> {
        let mut token = None;
        let mut m = self.mark;
        while m > 0 {
            m -= 1;
            token = Some(m);
            let ty = self.toks[m].ty;
            if ty != ENDMARKER && !(NEWLINE..=DEDENT).contains(&ty) {
                break;
            }
        }
        token
    }

    /// `_PyPegen_new_identifier`.
    pub fn new_identifier(&mut self, n: &[u8]) -> Option<Arc<str>> {
        let s = String::from_utf8_lossy(n);
        let id = if s.is_ascii() {
            s.into_owned()
        } else {
            unicode::nfkc(&s)
        };
        for forbidden in ["None", "True", "False"] {
            if id == forbidden {
                self.lx.err = Some(PyErr::Value(format!(
                    "identifier field can't represent '{forbidden}' constant"
                )));
                self.error_indicator = true;
                return None;
            }
        }
        Some(id.into())
    }

    fn name_from_token(&mut self, t: R) -> R {
        let Some(V::Tok(i)) = t else {
            return None;
        };
        let bytes = self.tok_bytes(i).to_vec();
        let Some(id) = self.new_identifier(&bytes) else {
            self.error_indicator = true;
            return None;
        };
        let loc = self.tok_loc(i);
        self.mk(
            Kind::Name,
            vec![Some(V::Ident(id)), Some(V::Simple(Kind::Load))],
            loc,
        )
    }

    /// The location of a token.
    pub fn tok_loc(&self, i: usize) -> Loc {
        let t = &self.toks[i];
        Loc {
            lineno: t.lineno,
            col_offset: t.col_offset,
            end_lineno: t.end_lineno,
            end_col_offset: t.end_col_offset,
        }
    }

    /// `_PyPegen_name_token`.
    pub fn name_token(&mut self) -> R {
        let t = self.expect_token(NAME);
        self.name_from_token(t)
    }

    /// `_PyPegen_string_token`.
    pub fn string_token(&mut self) -> R {
        self.expect_token(STRING)
    }

    /// `_PyPegen_soft_keyword_token`.
    pub fn soft_keyword_token(&mut self) -> R {
        let t = self.expect_token(NAME)?;
        let V::Tok(i) = t else { return None };
        if SOFT_KEYWORDS.iter().any(|k| ascii_eq(self.tok_bytes(i), k)) {
            return self.name_from_token(Some(t));
        }
        None
    }

    /// `_PyPegen_number_token`.
    pub fn number_token(&mut self) -> R {
        let Some(V::Tok(i)) = self.expect_token(NUMBER) else {
            return None;
        };
        let raw = String::from_utf8_lossy(self.tok_bytes(i)).into_owned();
        let s: String = raw.chars().filter(|&c| c != '_').collect();
        let lower = s.to_ascii_lowercase();
        let value = if lower.ends_with('j') {
            Const::Complex(s.into())
        } else if lower.starts_with("0x") || lower.starts_with("0o") || lower.starts_with("0b") {
            Const::Int(s.into())
        } else if lower.contains(['.', 'e']) {
            Const::Float(s.into())
        } else {
            // A decimal int: PyLong_FromString applies the digit limit when the
            // value does not fit a C long (more than 640 digits, so it cannot).
            let digits = s.len() as i64;
            let max = self.int_max_str_digits;
            if !s.starts_with('0') && digits > 640 && max > 0 && digits > max {
                self.error_indicator = true;
                let t = &self.toks[i];
                let (lineno, end_lineno) = (i64::from(t.lineno), i64::from(t.end_lineno));
                self.raise_error_known_location(
                    SyntaxErrorClass::SyntaxError,
                    lineno,
                    0,
                    end_lineno,
                    0,
                    format!(
                        "Exceeds the limit ({max} digits) for integer string conversion: value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit - Consider hexadecimal for huge integer literals to avoid decimal conversion limits."
                    ),
                );
                return None;
            }
            Const::Int(s.into())
        };
        let loc = self.tok_loc(i);
        self.mk(Kind::Constant, vec![Some(V::Const(value)), None], loc)
    }

    // ---------------------------------------------------------- lookahead

    /// `_PyPegen_lookahead` (and its `_for_expr` and `_for_stmt` forms).
    pub fn lookahead(&mut self, positive: bool, f: fn(&mut Parser) -> R) -> bool {
        let mark = self.mark;
        let res = f(self);
        self.mark = mark;
        res.is_some() == positive
    }

    /// `_PyPegen_lookahead_with_int(positive, _PyPegen_expect_token, p, ty)`.
    pub fn lookahead_tok(&mut self, positive: bool, ty: i32) -> bool {
        let mark = self.mark;
        let res = self.expect_token(ty);
        self.mark = mark;
        res.is_some() == positive
    }

    /// `_PyPegen_lookahead_with_string(positive, _PyPegen_expect_soft_keyword, p, kw)`.
    pub fn lookahead_soft(&mut self, positive: bool, keyword: &str) -> bool {
        let mark = self.mark;
        let res = self.expect_soft_keyword(keyword);
        self.mark = mark;
        res.is_some() == positive
    }

    // ---------------------------------------------------------- rule frames

    /// The depth check at a rule's entry: `p->level++ == MAXSTACK` (or CPython's
    /// C-stack check, modelled as never reached; see the crate docs).
    pub fn level_up(&mut self) {
        let hit = self.level == MAXSTACK;
        self.level += 1;
        self.peak_level = self.peak_level.max(self.level);
        if hit {
            self.stack_overflow();
        }
    }

    /// `_Pypegen_stack_overflow`.
    pub fn stack_overflow(&mut self) {
        self.error_indicator = true;
        self.lx.err = Some(PyErr::Memory(
            "Parser stack overflowed - Python source too complex to parse".to_owned(),
        ));
    }

    /// The `EXTRA` start of a rule: fills the token at `mark`; `None` on error.
    pub fn start_of(&mut self, mark: usize) -> Option<(i32, i32)> {
        if self.mark == self.fill() && !self.fill_token() {
            self.error_indicator = true;
            return None;
        }
        let t = &self.toks[mark];
        Some((t.lineno, t.col_offset))
    }

    /// The `EXTRA` end of an alternative; `None` when no token precedes.
    pub fn end_loc(&self) -> Option<(i32, i32)> {
        let t = &self.toks[self.last_nonwhitespace_token()?];
        Some((t.end_lineno, t.end_col_offset))
    }

    // ---------------------------------------------------------- nodes

    /// `_PyAST_<kind>(fields..., loc)`: build a node, checking the required
    /// fields as the generated constructors of `Python/Python-ast.c` do.
    pub fn mk(&mut self, kind: Kind, args: Vec<R>, loc: Loc) -> R {
        let specs = kind.fields();
        debug_assert_eq!(specs.len(), args.len(), "arity of {}", kind.name());
        let mut fields = Vec::with_capacity(specs.len());
        for (spec, arg) in specs.iter().zip(args) {
            if spec.seq {
                let items = match arg {
                    Some(V::Seq(items)) => items.iter().map(|v| to_field(v, spec.ty)).collect(),
                    _ => Vec::new(),
                };
                fields.push(F::Seq(items));
                continue;
            }
            match arg {
                None => {
                    if !spec.opt && spec.ty != Ty::Int {
                        self.lx.err = Some(PyErr::Value(format!(
                            "field '{}' is required for {}",
                            spec.name,
                            kind.name()
                        )));
                        return None;
                    }
                    fields.push(F::Null);
                }
                Some(v) => fields.push(to_field(&v, spec.ty)),
            }
        }
        let loc = if kind.located() { loc } else { Loc::default() };
        Some(V::Node(self.ast.push(Node { kind, fields, loc })))
    }

    // ---------------------------------------------------------- errors

    /// The line of the source an error points at, as `_PyPegen_raise_error_known_location`
    /// finds it when there is no file to read it from.
    fn error_line(&self, lineno: i64) -> String {
        let lx = &self.lx;
        let src = lx.source();
        if i64::from(lx.lineno) <= lineno && lx.inp() > lx.buf {
            return String::from_utf8_lossy(&src[lx.line_start..lx.inp()]).into_owned();
        }
        // get_error_line_from_tokenizer_buffers
        let buf_end = lx.inp();
        let mut cur = 0usize;
        for _ in 0..(lineno - 1).max(0) {
            match src[cur..].iter().position(|&b| b == b'\n') {
                Some(i) if cur + i < buf_end => cur += i + 1,
                _ => break,
            }
        }
        let end = src[cur..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(src.len(), |i| cur + i);
        String::from_utf8_lossy(&src[cur..end]).into_owned()
    }

    /// `_PyPegen_raise_error_known_location` (columns 1-based bytes, or
    /// [`CURRENT_POS`]).
    pub fn raise_error_known_location(
        &mut self,
        class: SyntaxErrorClass,
        lineno: i64,
        col_offset: i64,
        end_lineno: i64,
        end_col_offset: i64,
        msg: String,
    ) {
        if self.error_indicator && self.err_occurred() {
            return;
        }
        self.error_indicator = true;
        let mut end_lineno = end_lineno;
        let mut end_col_offset = end_col_offset;
        if end_lineno == CURRENT_POS {
            end_lineno = i64::from(self.lx.lineno);
        }
        if end_col_offset == CURRENT_POS {
            end_col_offset = (self.lx.cur - self.lx.line_start) as i64;
        }
        let error_line = self.error_line(lineno);
        let to_chars = |col: i64| -> i64 {
            let b = error_line.as_bytes();
            let col = col.clamp(0, b.len() as i64 + 1) as usize;
            String::from_utf8_lossy(&b[..col.min(b.len())])
                .chars()
                .count() as i64
                + i64::from(col > b.len())
        };
        let col_number = to_chars(col_offset);
        let end_col_number = if end_col_offset > 0 {
            to_chars(end_col_offset)
        } else {
            end_col_offset
        };
        self.lx.err = Some(PyErr::Syntax(SyntaxError {
            class,
            msg,
            filename: Some(self.lx.filename().to_owned()),
            lineno: Some(lineno),
            offset: Some(col_number),
            text: Some(error_line),
            end_lineno: Some(end_lineno),
            end_offset: Some(end_col_number),
        }));
    }

    /// `RAISE_ERROR_KNOWN_LOCATION` (0-based columns, made 1-based here).
    pub fn raise_known(
        &mut self,
        class: SyntaxErrorClass,
        lineno: i64,
        col_offset: i64,
        end_lineno: i64,
        end_col_offset: i64,
        msg: String,
    ) {
        let c = if col_offset == CURRENT_POS {
            CURRENT_POS
        } else {
            col_offset + 1
        };
        let e = if end_col_offset == CURRENT_POS {
            CURRENT_POS
        } else {
            end_col_offset + 1
        };
        self.raise_error_known_location(class, lineno, c, end_lineno, e, msg);
    }

    /// The `(lineno, col_offset, end_lineno, end_col_offset)` of a token or node.
    pub fn span(&self, v: &R) -> (i64, i64, i64, i64) {
        match v {
            Some(V::Tok(i)) => {
                let t = &self.toks[*i];
                (
                    i64::from(t.lineno),
                    i64::from(t.col_offset),
                    i64::from(t.end_lineno),
                    i64::from(t.end_col_offset),
                )
            }
            Some(V::Node(id)) => {
                let l = self.ast.node(*id).loc;
                (
                    i64::from(l.lineno),
                    i64::from(l.col_offset),
                    i64::from(l.end_lineno),
                    i64::from(l.end_col_offset),
                )
            }
            _ => (0, 0, 0, 0),
        }
    }

    /// `RAISE_SYNTAX_ERROR_KNOWN_LOCATION(a, msg)`.
    pub fn raise_known_location_of(&mut self, a: &R, msg: String) {
        let (l, c, el, ec) = self.span(a);
        self.raise_known(SyntaxErrorClass::SyntaxError, l, c, el, ec, msg);
    }

    /// `_PyPegen_raise_error`.
    pub fn raise_error(&mut self, class: SyntaxErrorClass, use_mark: bool, msg: String) {
        if self.error_indicator && self.err_occurred() {
            return;
        }
        if self.fill() == 0 {
            self.raise_error_known_location(class, 0, 0, 0, -1, msg);
            return;
        }
        if use_mark && self.mark == self.fill() && !self.fill_token() {
            self.error_indicator = true;
            return;
        }
        let ti = self
            .known_err_token
            .unwrap_or(if use_mark { self.mark } else { self.fill() - 1 });
        let t = &self.toks[ti];
        let col_offset = if t.col_offset == -1 {
            if self.lx.cur == self.lx.buf {
                0
            } else {
                (self.lx.cur - self.lx.line_start) as i64
            }
        } else {
            i64::from(t.col_offset) + 1
        };
        let end_col_offset = if t.end_col_offset != -1 {
            i64::from(t.end_col_offset) + 1
        } else {
            -1
        };
        let (lineno, end_lineno) = (i64::from(t.lineno), i64::from(t.end_lineno));
        self.raise_error_known_location(class, lineno, col_offset, end_lineno, end_col_offset, msg);
    }

    /// `raise_unclosed_parentheses_error`.
    pub fn raise_unclosed_parentheses_error(&mut self) {
        let (c, line, col) = self.lx.paren(self.lx.level - 1);
        self.raise_known(
            SyntaxErrorClass::SyntaxError,
            i64::from(line),
            i64::from(col),
            i64::from(line),
            -1,
            format!("'{}' was never closed", c as char),
        );
    }

    /// `_Pypegen_tokenizer_error`.
    pub fn tokenizer_error(&mut self) {
        if self.err_occurred() {
            return;
        }
        self.error_indicator = true;
        let mut col_offset: i64 = -1;
        let (class, msg) = match self.lx.done {
            Done::Eof => {
                if self.lx.level != 0 {
                    self.raise_unclosed_parentheses_error();
                } else {
                    self.raise_error(
                        SyntaxErrorClass::SyntaxError,
                        false,
                        "unexpected EOF while parsing".to_owned(),
                    );
                }
                return;
            }
            Done::Dedent => {
                self.raise_error(
                    SyntaxErrorClass::IndentationError,
                    false,
                    "unindent does not match any outer indentation level".to_owned(),
                );
                return;
            }
            Done::ColumnOverflow => {
                self.lx.err = Some(PyErr::Overflow(
                    "Parser column offset overflow - source line is too big".to_owned(),
                ));
                return;
            }
            Done::TabSpace => (
                SyntaxErrorClass::TabError,
                "inconsistent use of tabs and spaces in indentation",
            ),
            Done::TooDeep => (
                SyntaxErrorClass::IndentationError,
                "too many levels of indentation",
            ),
            Done::LineCont => {
                col_offset = self.lx.cur as i64 - self.lx.buf as i64 - 1;
                (
                    SyntaxErrorClass::SyntaxError,
                    "unexpected character after line continuation character",
                )
            }
            _ => (SyntaxErrorClass::SyntaxError, "unknown parsing error"),
        };
        let lineno = i64::from(self.lx.lineno);
        self.raise_known(
            class,
            lineno,
            if col_offset >= 0 { col_offset } else { 0 },
            lineno,
            -1,
            msg.to_owned(),
        );
    }
}

/// A [`V`] as the field value of a node.
pub(crate) fn to_field(v: &V, ty: Ty) -> F {
    match v {
        V::Node(id) => F::Node(*id),
        V::Null => F::Null,
        V::Simple(k) => F::Simple(*k),
        V::Int(n) => F::Int(*n),
        V::Ident(s) | V::Str(s) => match ty {
            Ty::Str => F::Str(PyStr::from_text(s)),
            Ty::Constant => F::Const(Const::Str(PyStr::from_text(s))),
            _ => F::Ident(s.clone()),
        },
        V::PStr(s) => match ty {
            Ty::Constant => F::Const(Const::Str(s.clone())),
            Ty::Ident => F::Ident(s.to_string_lossy().into()),
            _ => F::Str(s.clone()),
        },
        V::Const(c) => F::Const(c.clone()),
        V::Seq(items) => F::Seq(items.iter().map(|x| to_field(x, ty)).collect()),
        V::Tok(_) | V::Aux(_) => F::Null,
    }
}
