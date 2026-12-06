//! Port of CPython 3.14.10's C tokenizer for UTF-8 string input
//! (`Parser/lexer/lexer.c`, `Parser/lexer/state.c`, `Parser/tokenizer/helpers.c`
//! and `Parser/tokenizer/utf8_tokenizer.c`), as `compile()` runs it for a `str`
//! source (`PyCF_IGNORE_COOKIE`).
//!
//! The state machine is a line-by-line transcription; byte offsets into the
//! newline-translated input stand in for the C pointers. Parts the parser never
//! reaches from `ast.parse` are left out: interactive input, type comments
//! (`type_comments=False`), the `tokenize` module's extra tokens, and decoding
//! (the input is already valid UTF-8 without NUL bytes).

use crate::errors::{PyErr, SyntaxError, SyntaxErrorClass, Warning, WarningCategory};
use crate::generated::tokens::{
    one_char, three_chars, two_chars, DEDENT, DOT, ELLIPSIS, ENDMARKER, ERRORTOKEN, FSTRING_END,
    FSTRING_MIDDLE, FSTRING_START, INDENT, NAME, NEWLINE, NUMBER, OP, STRING, TSTRING_END,
    TSTRING_MIDDLE, TSTRING_START,
};
use crate::unicode;

/// `EOF` as `tok_nextc` returns it.
pub const EOF: i32 = -1;
/// Max indentation level.
pub const MAXINDENT: usize = 100;
/// Max parentheses level.
pub const MAXLEVEL: usize = 200;
/// Max f-string nesting level.
pub const MAXFSTRINGLEVEL: usize = 150;
const MAX_EXPR_NESTING: i32 = 3;
const TABSIZE: i32 = 8;
const ALTTABSIZE: i32 = 1;

/// The tokenizer's status (`tok->done`, the `E_*` codes of `errcode.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    /// `E_OK`.
    Ok,
    /// `E_EOF`.
    Eof,
    /// `E_ERROR`: an exception was raised.
    Error,
    /// `E_TABSPACE`.
    TabSpace,
    /// `E_TOODEEP`.
    TooDeep,
    /// `E_DEDENT`.
    Dedent,
    /// `E_EOFS`: end of file inside a triple-quoted string.
    Eofs,
    /// `E_EOLS`: end of line inside a single-quoted string.
    Eols,
    /// `E_LINECONT`.
    LineCont,
    /// `E_COLUMNOVERFLOW`.
    ColumnOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeKind {
    Regular,
    FString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringKind {
    F,
    T,
}

/// `tokenizer_mode`.
#[derive(Clone, Copy, Debug)]
struct Mode {
    kind: ModeKind,
    curly_bracket_depth: i32,
    curly_bracket_expr_start_depth: i32,
    quote: u8,
    quote_size: i32,
    raw: bool,
    start: usize,
    multi_line_start: usize,
    first_line: i32,
    last_expr_start: Option<usize>,
    in_debug: bool,
    in_format_spec: bool,
    string_kind: StringKind,
}

impl Mode {
    /// The mode `_PyTokenizer_tok_new` puts at the bottom of the stack: regular,
    /// with every other field zero (a C compound literal).
    fn regular() -> Mode {
        Mode {
            kind: ModeKind::Regular,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: 0,
            quote: 0,
            quote_size: 0,
            raw: false,
            start: 0,
            multi_line_start: 0,
            first_line: 0,
            last_expr_start: None,
            in_debug: false,
            in_format_spec: false,
            string_kind: StringKind::F,
        }
    }

    fn string_prefix(&self) -> char {
        if self.string_kind == StringKind::T {
            't'
        } else {
            'f'
        }
    }

    fn middle(&self) -> i32 {
        if self.string_kind == StringKind::T {
            TSTRING_MIDDLE
        } else {
            FSTRING_MIDDLE
        }
    }

    fn end(&self) -> i32 {
        if self.string_kind == StringKind::T {
            TSTRING_END
        } else {
            FSTRING_END
        }
    }

    /// `INSIDE_FSTRING_EXPR`.
    fn inside_expr(&self) -> bool {
        self.curly_bracket_expr_start_depth >= 0
    }

    /// `INSIDE_FSTRING_EXPR_AT_TOP`.
    fn inside_expr_at_top(&self) -> bool {
        self.curly_bracket_depth - self.curly_bracket_expr_start_depth == 1
    }
}

/// `struct token`: one token as the tokenizer returns it. Offsets are bytes of
/// [`Lexer::source`]; columns are byte columns, -1 when unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// The token type (`generated::tokens`).
    pub kind: i32,
    /// The parenthesis level when the token was made.
    pub level: i32,
    /// First line.
    pub lineno: i32,
    /// Byte column of the start, or -1.
    pub col_offset: i32,
    /// Last line.
    pub end_lineno: i32,
    /// Byte column of the end, or -1.
    pub end_col_offset: i32,
    /// Byte offset of the first byte, if the token has text.
    pub start: Option<usize>,
    /// Byte offset after the last byte, if the token has text.
    pub end: Option<usize>,
    /// The f-string debug or t-string interpolation text, for `!`, `:` and `}`.
    pub metadata: Option<String>,
}

/// `ISSTRINGLIT`.
fn is_string_lit(kind: i32) -> bool {
    kind == STRING || kind == FSTRING_MIDDLE || kind == TSTRING_MIDDLE
}

fn is_potential_identifier_start(c: i32) -> bool {
    (b'a' as i32..=b'z' as i32).contains(&c)
        || (b'A' as i32..=b'Z' as i32).contains(&c)
        || c == b'_' as i32
        || c >= 128
}

fn is_potential_identifier_char(c: i32) -> bool {
    is_potential_identifier_start(c) || (b'0' as i32..=b'9' as i32).contains(&c)
}

fn is_digit(c: i32) -> bool {
    (b'0' as i32..=b'9' as i32).contains(&c)
}

fn is_xdigit(c: i32) -> bool {
    is_digit(c)
        || (b'a' as i32..=b'f' as i32).contains(&c)
        || (b'A' as i32..=b'F' as i32).contains(&c)
}

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

fn ch(c: i32) -> char {
    char::from_u32(c as u32).unwrap_or('\u{FFFD}')
}

/// `_PyTokenizer_translate_newlines(s, exec_input=1, preserve_crlf=0)`: `\r\n`
/// and `\r` become `\n`, a final newline is added when the text has none, and
/// the text stops at a NUL byte (it is a C string).
pub fn translate_newlines(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 1);
    let mut skip_next_lf = false;
    let mut c: u8 = 0;
    let mut i = 0;
    while i < s.len() && s[i] != 0 {
        c = s[i];
        if skip_next_lf {
            skip_next_lf = false;
            if c == b'\n' {
                i += 1;
                c = if i < s.len() { s[i] } else { 0 };
                if c == 0 {
                    break;
                }
            }
        }
        if c == b'\r' {
            skip_next_lf = true;
            c = b'\n';
        }
        out.push(c);
        i += 1;
    }
    if c != b'\n' && c != 0 {
        out.push(b'\n');
    }
    out
}

/// Convert a 1-based byte column of `line` into a 1-based character column.
fn byte_col_to_char_col(line: &[u8], byte_col: i32) -> i32 {
    let mut char_col = 1;
    for i in 0..(byte_col - 1).max(0) as usize {
        if line.get(i).is_some_and(|b| b & 0xC0 != 0x80) {
            char_col += 1;
        }
    }
    char_col
}

/// The tokenizer state (`struct tok_state`).
pub struct Lexer {
    src: Vec<u8>,
    filename: String,
    pub(crate) buf: usize,
    pub(crate) cur: usize,
    inp: usize,
    start: Option<usize>,
    /// `tok->done`.
    pub done: Done,
    indent: usize,
    indstack: [i32; MAXINDENT],
    atbol: bool,
    pendin: i32,
    /// The current line number.
    pub lineno: i32,
    first_lineno: i32,
    starting_col_offset: i32,
    col_offset: i32,
    /// The parenthesis nesting level.
    pub level: usize,
    parenstack: [u8; MAXLEVEL],
    parenlinenostack: [i32; MAXLEVEL],
    parencolstack: [i32; MAXLEVEL],
    altindstack: [i32; MAXINDENT],
    cont_line: bool,
    pub(crate) line_start: usize,
    multi_line_start: usize,
    report_warnings: bool,
    modes: Vec<Mode>,
    mode_index: usize,
    /// `tok->barry_as_bdfl`: `<>` is the `!=` operator.
    pub barry_as_bdfl: bool,
    /// Turn warnings into `SyntaxError`s, as a `-W error` filter would.
    pub warnings_as_errors: bool,
    /// The warnings emitted so far, in order.
    pub warnings: Vec<Warning>,
    /// The pending exception (`PyErr_Occurred()`).
    pub err: Option<PyErr>,
}

impl Lexer {
    /// `_PyTokenizer_FromUTF8(str, exec_input=1, preserve_crlf=0)` with
    /// `tok->filename` set.
    ///
    /// The caller must refuse a source holding a NUL byte first: `compile()` (and
    /// so `ast.parse`) raises `SyntaxError: source code string cannot contain null
    /// bytes` before it creates the tokenizer. Given one anyway, the text ends at
    /// the NUL, as the C string would.
    pub fn new(source: &str, filename: &str) -> Lexer {
        debug_assert!(
            !source.as_bytes().contains(&0),
            "refuse NUL before tokenizing"
        );
        let src = translate_newlines(source.as_bytes());
        Lexer {
            src,
            filename: filename.to_owned(),
            buf: 0,
            cur: 0,
            inp: 0,
            start: None,
            done: Done::Ok,
            indent: 0,
            indstack: [0; MAXINDENT],
            atbol: true,
            pendin: 0,
            lineno: 0,
            first_lineno: 0,
            starting_col_offset: -1,
            col_offset: -1,
            level: 0,
            parenstack: [0; MAXLEVEL],
            parenlinenostack: [0; MAXLEVEL],
            parencolstack: [0; MAXLEVEL],
            altindstack: [0; MAXINDENT],
            cont_line: false,
            line_start: 0,
            multi_line_start: 0,
            report_warnings: true,
            modes: vec![Mode::regular(); MAXFSTRINGLEVEL],
            mode_index: 0,
            barry_as_bdfl: false,
            warnings_as_errors: false,
            warnings: Vec::new(),
            err: None,
        }
    }

    /// The newline-translated input the token offsets index.
    pub fn source(&self) -> &[u8] {
        &self.src
    }

    /// The filename warnings and errors carry.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// The bytes of a token.
    pub fn text(&self, token: &Token) -> &[u8] {
        match (token.start, token.end) {
            (Some(s), Some(e)) if s <= e && e <= self.src.len() => &self.src[s..e],
            _ => b"",
        }
    }

    /// `tok->tok_mode_stack_index`.
    pub fn mode_stack_index(&self) -> usize {
        self.mode_index
    }

    /// `tok->inp`: the end of the line read so far.
    pub(crate) fn inp(&self) -> usize {
        self.inp
    }

    /// `TOK_GET_STRING_PREFIX(tok)`: `t` inside a t-string, else `f`.
    pub fn string_prefix(&self) -> char {
        self.modes[self.mode_index].string_prefix()
    }

    /// `TOK_GET_MODE(tok)->raw` when inside an f-string or t-string.
    pub fn current_mode_raw(&self) -> Option<bool> {
        (self.mode_index > 0).then(|| self.modes[self.mode_index].raw)
    }

    /// `(parenstack, parenlinenostack, parencolstack)` of an open bracket level.
    pub fn paren(&self, level: usize) -> (u8, i32, i32) {
        (
            self.parenstack[level],
            self.parenlinenostack[level],
            self.parencolstack[level],
        )
    }

    // -------------------------------------------------------- input

    /// `tok_underflow_string`.
    fn underflow(&mut self) -> bool {
        let end = match self.src[self.inp..].iter().position(|&b| b == b'\n') {
            Some(i) => self.inp + i + 1,
            None => {
                if self.src.len() == self.inp {
                    self.done = Done::Eof;
                    return false;
                }
                self.src.len()
            }
        };
        if self.start.is_none() {
            self.buf = self.cur;
        }
        self.line_start = self.cur;
        self.lineno += 1;
        self.col_offset = 0;
        self.inp = end;
        true
    }

    /// `tok_nextc`.
    fn nextc(&mut self) -> i32 {
        loop {
            if self.cur != self.inp {
                if (self.col_offset as u32) >= i32::MAX as u32 {
                    self.done = Done::ColumnOverflow;
                    return EOF;
                }
                self.col_offset += 1;
                let c = self.src[self.cur];
                self.cur += 1;
                return i32::from(c);
            }
            if self.done != Done::Ok {
                return EOF;
            }
            if !self.underflow() {
                self.cur = self.inp;
                return EOF;
            }
            self.line_start = self.cur;
            if self.src[self.line_start..self.inp].contains(&0) {
                self.syntaxerror("source code cannot contain null bytes".to_owned());
                self.cur = self.inp;
                return EOF;
            }
        }
    }

    /// `tok_backup`.
    fn backup(&mut self, c: i32) {
        if c != EOF {
            debug_assert!(self.cur > self.buf, "tokenizer beginning of buffer");
            self.cur -= 1;
            debug_assert_eq!(
                i32::from(self.src[self.cur]),
                c,
                "tok_backup: wrong character"
            );
            self.col_offset -= 1;
        }
    }

    fn at(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    // -------------------------------------------------------- errors

    fn syntaxerror_range(&mut self, msg: String, col_offset: i32, end_col_offset: i32) -> i32 {
        if self.done == Done::Error {
            return ERRORTOKEN;
        }
        let line = &self.src[self.line_start..];
        let upto = self.cur.saturating_sub(self.line_start);
        let mut errtext = String::from_utf8_lossy(&line[..upto.min(line.len())]).into_owned();
        let mut col = col_offset;
        if col == -1 {
            col = errtext.chars().count() as i32;
        } else if col > 0 {
            col = byte_col_to_char_col(line, col);
        }
        let mut end = end_col_offset;
        if end == -1 {
            end = col;
        } else if end > 0 {
            end = byte_col_to_char_col(line, end);
        }
        let line_len = line
            .iter()
            .position(|&b| b == b'\n' || b == 0)
            .unwrap_or(line.len());
        if line_len != upto {
            errtext = String::from_utf8_lossy(&line[..line_len]).into_owned();
        }
        self.err = Some(PyErr::Syntax(SyntaxError {
            class: SyntaxErrorClass::SyntaxError,
            msg,
            filename: Some(self.filename.clone()),
            lineno: Some(i64::from(self.lineno)),
            offset: Some(i64::from(col)),
            text: Some(errtext),
            end_lineno: Some(i64::from(self.lineno)),
            end_offset: Some(i64::from(end)),
        }));
        self.done = Done::Error;
        ERRORTOKEN
    }

    /// `_PyTokenizer_syntaxerror`.
    fn syntaxerror(&mut self, msg: String) -> i32 {
        self.syntaxerror_range(msg, -1, -1)
    }

    /// `_PyTokenizer_indenterror`.
    fn indenterror(&mut self) -> i32 {
        self.done = Done::TabSpace;
        self.cur = self.inp;
        ERRORTOKEN
    }

    /// `_PyTokenizer_parser_warn(tok, PyExc_SyntaxWarning, ...)`: 0, or -1 when the
    /// warning became an error.
    fn parser_warn(&mut self, msg: String) -> i32 {
        if !self.report_warnings {
            return 0;
        }
        if self.warnings_as_errors {
            self.syntaxerror(msg);
            self.done = Done::Error;
            return -1;
        }
        self.warnings.push(Warning {
            category: WarningCategory::SyntaxWarning,
            message: msg,
            lineno: i64::from(self.lineno),
        });
        0
    }

    /// `_PyTokenizer_warn_invalid_escape_sequence`: 0, or nonzero on error.
    fn warn_invalid_escape_sequence(&mut self, c: i32) -> i32 {
        if !self.report_warnings {
            return 0;
        }
        let c = ch(c);
        if self.warnings_as_errors {
            return self.syntaxerror(format!(
                "\"\\{c}\" is an invalid escape sequence. Did you mean \"\\\\{c}\"? A raw string is also an option."
            ));
        }
        self.warnings.push(Warning {
            category: WarningCategory::SyntaxWarning,
            message: format!(
                "\"\\{c}\" is an invalid escape sequence. Such sequences will not work in the future. Did you mean \"\\\\{c}\"? A raw string is also an option."
            ),
            lineno: i64::from(self.lineno),
        });
        0
    }

    // -------------------------------------------------------- tokens

    /// `_PyLexer_token_setup` (`MAKE_TOKEN`).
    fn make(
        &self,
        kind: i32,
        start: Option<usize>,
        end: Option<usize>,
        metadata: Option<String>,
    ) -> Token {
        let mut t = Token {
            kind,
            level: self.level as i32,
            lineno: if is_string_lit(kind) {
                self.first_lineno
            } else {
                self.lineno
            },
            col_offset: -1,
            end_lineno: self.lineno,
            end_col_offset: -1,
            start,
            end,
            metadata,
        };
        if start.is_some() && end.is_some() {
            t.col_offset = self.starting_col_offset;
            t.end_col_offset = self.col_offset;
        }
        t
    }

    fn lookahead(&mut self, test: &[u8]) -> bool {
        let mut s = 0;
        loop {
            let c = self.nextc();
            let res = if s == test.len() {
                !is_potential_identifier_char(c)
            } else if c == i32::from(test[s]) {
                s += 1;
                continue;
            } else {
                false
            };
            self.backup(c);
            while s != 0 {
                s -= 1;
                self.backup(i32::from(test[s]));
            }
            return res;
        }
    }

    /// `verify_end_of_number`: false on error.
    fn verify_end_of_number(&mut self, c: i32, kind: &str) -> bool {
        let mut r = false;
        if c == i32::from(b'a') {
            r = self.lookahead(b"nd");
        } else if c == i32::from(b'e') {
            r = self.lookahead(b"lse");
        } else if c == i32::from(b'f') {
            r = self.lookahead(b"or");
        } else if c == i32::from(b'i') {
            let c2 = self.nextc();
            if c2 == i32::from(b'f') || c2 == i32::from(b'n') || c2 == i32::from(b's') {
                r = true;
            }
            self.backup(c2);
        } else if c == i32::from(b'o') {
            r = self.lookahead(b"r");
        } else if c == i32::from(b'n') {
            r = self.lookahead(b"ot");
        }
        if r {
            self.backup(c);
            if self.parser_warn(format!("invalid {kind} literal")) != 0 {
                return false;
            }
            self.nextc();
        } else if c < 128 && is_potential_identifier_char(c) {
            self.backup(c);
            self.syntaxerror(format!("invalid {kind} literal"));
            return false;
        }
        true
    }

    /// `verify_identifier`: false on error.
    fn verify_identifier(&mut self) -> bool {
        let start = self.start.unwrap_or(0);
        let Ok(s) = std::str::from_utf8(&self.src[start..self.cur]) else {
            // Unreachable for valid UTF-8 input (a decode error in C).
            self.done = Done::Error;
            return false;
        };
        let s = s.to_owned();
        let len = s.chars().count();
        let invalid = unicode::scan_identifier(&s);
        if invalid < len {
            let c = s.chars().nth(invalid).unwrap_or('\u{FFFD}');
            if invalid + 1 < len {
                let bytes: usize = s.chars().take(invalid + 1).map(char::len_utf8).sum();
                self.cur = start + bytes;
            }
            let cp = c as u32;
            if unicode::is_printable(cp) {
                self.syntaxerror(format!("invalid character '{c}' (U+{cp:04X})"));
            } else {
                self.syntaxerror(format!("invalid non-printable character U+{cp:04X}"));
            }
            return false;
        }
        true
    }

    /// `tok_decimal_tail`: the next character, or 0 on error.
    fn decimal_tail(&mut self) -> i32 {
        let mut c;
        loop {
            loop {
                c = self.nextc();
                if !is_digit(c) {
                    break;
                }
            }
            if c != i32::from(b'_') {
                break;
            }
            c = self.nextc();
            if !is_digit(c) {
                self.backup(c);
                self.syntaxerror("invalid decimal literal".to_owned());
                return 0;
            }
        }
        c
    }

    /// `tok_continuation_line`: the next character, or -1 on error.
    fn continuation_line(&mut self) -> i32 {
        let mut c = self.nextc();
        if c == i32::from(b'\r') {
            c = self.nextc();
        }
        if c != i32::from(b'\n') {
            self.done = Done::LineCont;
            return -1;
        }
        c = self.nextc();
        if c == EOF {
            self.done = Done::Eof;
            self.cur = self.inp;
            return -1;
        }
        self.backup(c);
        c
    }

    fn prefix_error(&mut self, p1: &str, p2: &str) -> i32 {
        let start = self.start.unwrap_or(0);
        let col = (start + 1 - self.line_start) as i32;
        let end = (self.cur - self.line_start) as i32;
        self.syntaxerror_range(
            format!("'{p1}' and '{p2}' prefixes are incompatible"),
            col,
            end,
        );
        -1
    }

    /// `maybe_raise_syntax_error_for_string_prefixes`.
    fn check_string_prefixes(&mut self, b: bool, r: bool, u: bool, f: bool, t: bool) -> i32 {
        if u && b {
            return self.prefix_error("u", "b");
        }
        if u && r {
            return self.prefix_error("u", "r");
        }
        if u && f {
            return self.prefix_error("u", "f");
        }
        if u && t {
            return self.prefix_error("u", "t");
        }
        if b && f {
            return self.prefix_error("b", "f");
        }
        if b && t {
            return self.prefix_error("b", "t");
        }
        if f && t {
            return self.prefix_error("f", "t");
        }
        0
    }

    /// `set_ftstring_expr`: the metadata of a `}`, `:` or `!` token.
    fn ftstring_expr(&self, mode: usize) -> Option<String> {
        let m = &self.modes[mode];
        if !(m.in_debug || m.string_kind == StringKind::T) {
            return None;
        }
        let from = m.last_expr_start.unwrap_or(0);
        let to = self.start.unwrap_or(from).max(from);
        let expr = &self.src[from..to];
        let mut hash_detected = false;
        let mut in_string = false;
        let mut quote_char = 0u8;
        let mut i = 0;
        while i < expr.len() {
            let c = expr[i];
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' || c == b'\'' {
                if !in_string {
                    in_string = true;
                    quote_char = c;
                } else if c == quote_char {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            if c == b'#' && !in_string {
                hash_detected = true;
                break;
            }
            i += 1;
        }
        if !hash_detected {
            return Some(String::from_utf8_lossy(expr).into_owned());
        }
        let mut out = Vec::with_capacity(expr.len());
        let mut i = 0;
        in_string = false;
        quote_char = 0;
        while i < expr.len() {
            let c = expr[i];
            if c == b'\\' {
                out.push(c);
                i += 1;
                if i < expr.len() {
                    out.push(expr[i]);
                }
            } else if c == b'"' || c == b'\'' {
                if !in_string {
                    in_string = true;
                    quote_char = c;
                } else if c == quote_char {
                    in_string = false;
                }
                out.push(c);
            } else if c == b'#' && !in_string {
                while i < expr.len() && expr[i] != b'\n' {
                    i += 1;
                }
                if i < expr.len() {
                    out.push(b'\n');
                }
            } else {
                out.push(c);
            }
            i += 1;
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    /// `_PyTokenizer_Get`: the next token.
    pub fn next_token(&mut self) -> Token {
        let mode = self.mode_index;
        if self.modes[mode].kind == ModeKind::Regular {
            self.get_normal_mode(mode)
        } else {
            self.get_fstring_mode(mode)
        }
    }

    fn error_token(&self) -> Token {
        self.make(ERRORTOKEN, None, None, None)
    }

    /// `tok_get_normal_mode`.
    #[allow(clippy::cognitive_complexity)]
    fn get_normal_mode(&mut self, cm: usize) -> Token {
        let mut c: i32;
        'nextline: loop {
            self.start = None;
            self.starting_col_offset = -1;
            let mut blankline = false;

            // Get indentation level.
            if self.atbol {
                let mut col: i32 = 0;
                let mut altcol: i32 = 0;
                self.atbol = false;
                let mut cont_line_col = 0;
                loop {
                    c = self.nextc();
                    if c == i32::from(b' ') {
                        col += 1;
                        altcol += 1;
                    } else if c == i32::from(b'\t') {
                        col = (col / TABSIZE + 1) * TABSIZE;
                        altcol = (altcol / ALTTABSIZE + 1) * ALTTABSIZE;
                    } else if c == 0x0C {
                        col = 0;
                        altcol = 0;
                    } else if c == i32::from(b'\\') {
                        cont_line_col = if cont_line_col != 0 {
                            cont_line_col
                        } else {
                            col
                        };
                        c = self.continuation_line();
                        if c == -1 {
                            return self.error_token();
                        }
                    } else if c == EOF && self.err.is_some() {
                        return self.error_token();
                    } else {
                        break;
                    }
                }
                self.backup(c);
                if c == i32::from(b'#') || c == i32::from(b'\n') || c == i32::from(b'\r') {
                    blankline = true;
                }
                if !blankline && self.level == 0 {
                    if cont_line_col != 0 {
                        col = cont_line_col;
                        altcol = cont_line_col;
                    }
                    if col == self.indstack[self.indent] {
                        if altcol != self.altindstack[self.indent] {
                            let k = self.indenterror();
                            return self.make(k, None, None, None);
                        }
                    } else if col > self.indstack[self.indent] {
                        if self.indent + 1 >= MAXINDENT {
                            self.done = Done::TooDeep;
                            self.cur = self.inp;
                            return self.error_token();
                        }
                        if altcol <= self.altindstack[self.indent] {
                            let k = self.indenterror();
                            return self.make(k, None, None, None);
                        }
                        self.pendin += 1;
                        self.indent += 1;
                        self.indstack[self.indent] = col;
                        self.altindstack[self.indent] = altcol;
                    } else {
                        while self.indent > 0 && col < self.indstack[self.indent] {
                            self.pendin -= 1;
                            self.indent -= 1;
                        }
                        if col != self.indstack[self.indent] {
                            self.done = Done::Dedent;
                            self.cur = self.inp;
                            return self.error_token();
                        }
                        if altcol != self.altindstack[self.indent] {
                            let k = self.indenterror();
                            return self.make(k, None, None, None);
                        }
                    }
                }
            }

            self.start = Some(self.cur);
            self.starting_col_offset = self.col_offset;

            // Return pending indents/dedents.
            if self.pendin != 0 {
                if self.pendin < 0 {
                    self.pendin += 1;
                    return self.make(DEDENT, None, None, None);
                }
                self.pendin -= 1;
                return self.make(INDENT, None, None, None);
            }

            // Peek ahead at the next character.
            c = self.nextc();
            self.backup(c);

            'again: loop {
                self.start = None;
                // Skip spaces.
                loop {
                    c = self.nextc();
                    if !(c == i32::from(b' ') || c == i32::from(b'\t') || c == 0x0C) {
                        break;
                    }
                }
                // Set start of current token.
                self.start = Some(self.cur.saturating_sub(1));
                self.starting_col_offset = self.col_offset - 1;

                // Skip comment.
                if c == i32::from(b'#') {
                    while c != EOF && c != i32::from(b'\n') && c != i32::from(b'\r') {
                        c = self.nextc();
                    }
                }

                // Check for EOF and errors now.
                if c == EOF {
                    if self.level != 0 {
                        return self.error_token();
                    }
                    let k = if self.done == Done::Eof {
                        ENDMARKER
                    } else {
                        ERRORTOKEN
                    };
                    return self.make(k, None, None, None);
                }

                let tok_start = self.start.unwrap_or(0);
                // Identifier (most frequent token!).
                let mut nonascii = false;
                let mut jump: Option<bool> = None; // Some(true): f_string_quote, Some(false): letter_quote
                if is_potential_identifier_start(c) {
                    // Process the various legal combinations of b"", r"", u"", f"" and t"".
                    let (mut saw_b, mut saw_r, mut saw_u, mut saw_f, mut saw_t) =
                        (false, false, false, false, false);
                    loop {
                        if !saw_b && (c == i32::from(b'b') || c == i32::from(b'B')) {
                            saw_b = true;
                        } else if !saw_u && (c == i32::from(b'u') || c == i32::from(b'U')) {
                            saw_u = true;
                        } else if !saw_r && (c == i32::from(b'r') || c == i32::from(b'R')) {
                            saw_r = true;
                        } else if !saw_f && (c == i32::from(b'f') || c == i32::from(b'F')) {
                            saw_f = true;
                        } else if !saw_t && (c == i32::from(b't') || c == i32::from(b'T')) {
                            saw_t = true;
                        } else {
                            break;
                        }
                        c = self.nextc();
                        if c == i32::from(b'"') || c == i32::from(b'\'') {
                            if self.check_string_prefixes(saw_b, saw_r, saw_u, saw_f, saw_t) < 0 {
                                return self.error_token();
                            }
                            jump = Some(saw_f || saw_t);
                            break;
                        }
                    }
                    if jump.is_none() {
                        while is_potential_identifier_char(c) {
                            if c >= 128 {
                                nonascii = true;
                            }
                            c = self.nextc();
                        }
                        self.backup(c);
                        if nonascii && !self.verify_identifier() {
                            return self.error_token();
                        }
                        return self.make(NAME, self.start, Some(self.cur), None);
                    }
                }

                if jump.is_none() {
                    if c == i32::from(b'\r') {
                        c = self.nextc();
                    }

                    // Newline.
                    if c == i32::from(b'\n') {
                        self.atbol = true;
                        if blankline || self.level > 0 {
                            continue 'nextline;
                        }
                        self.cont_line = false;
                        return self.make(NEWLINE, self.start, Some(self.cur - 1), None);
                    }

                    // Period or number starting with period?
                    let mut fraction_entry = false;
                    if c == i32::from(b'.') {
                        c = self.nextc();
                        if is_digit(c) {
                            fraction_entry = true;
                        } else if c == i32::from(b'.') {
                            c = self.nextc();
                            if c == i32::from(b'.') {
                                return self.make(ELLIPSIS, self.start, Some(self.cur), None);
                            }
                            self.backup(c);
                            self.backup(i32::from(b'.'));
                            return self.make(DOT, self.start, Some(self.cur), None);
                        } else {
                            self.backup(c);
                            return self.make(DOT, self.start, Some(self.cur), None);
                        }
                    }

                    // Number.
                    if fraction_entry || is_digit(c) {
                        return self.number(c, fraction_entry);
                    }
                }

                // f_string_quote:
                if jump != Some(false)
                    && matches!(lower(self.at(tok_start)), b'f' | b'r' | b't')
                    && (c == i32::from(b'\'') || c == i32::from(b'"'))
                {
                    return self.fstring_start(c, tok_start);
                }

                // letter_quote: String.
                if c == i32::from(b'\'') || c == i32::from(b'"') {
                    return self.string(c, tok_start);
                }

                // Line continuation.
                if c == i32::from(b'\\') {
                    if self.continuation_line() == -1 {
                        return self.error_token();
                    }
                    self.cont_line = true;
                    continue 'again;
                }

                return self.punctuation(c, cm);
            }
        }
    }

    /// The number branch of `tok_get_normal_mode`, from its first character
    /// (or from `fraction:` after a leading `.`).
    fn number(&mut self, first: i32, fraction_entry: bool) -> Token {
        let mut c = first;
        // The C code jumps between these labels.
        #[derive(PartialEq)]
        enum At {
            Fraction,
            Exponent,
            Imaginary,
            AfterInt,
        }
        let mut at;
        if fraction_entry {
            at = At::Fraction;
        } else if c == i32::from(b'0') {
            // Hex, octal or binary -- maybe.
            c = self.nextc();
            if c == i32::from(b'x') || c == i32::from(b'X') {
                c = self.nextc();
                loop {
                    if c == i32::from(b'_') {
                        c = self.nextc();
                    }
                    if !is_xdigit(c) {
                        self.backup(c);
                        let k = self.syntaxerror("invalid hexadecimal literal".to_owned());
                        return self.make(k, None, None, None);
                    }
                    loop {
                        c = self.nextc();
                        if !is_xdigit(c) {
                            break;
                        }
                    }
                    if c != i32::from(b'_') {
                        break;
                    }
                }
                if !self.verify_end_of_number(c, "hexadecimal") {
                    return self.error_token();
                }
                self.backup(c);
                return self.make(NUMBER, self.start, Some(self.cur), None);
            } else if c == i32::from(b'o') || c == i32::from(b'O') {
                c = self.nextc();
                loop {
                    if c == i32::from(b'_') {
                        c = self.nextc();
                    }
                    if c < i32::from(b'0') || c >= i32::from(b'8') {
                        if is_digit(c) {
                            let k = self
                                .syntaxerror(format!("invalid digit '{}' in octal literal", ch(c)));
                            return self.make(k, None, None, None);
                        }
                        self.backup(c);
                        let k = self.syntaxerror("invalid octal literal".to_owned());
                        return self.make(k, None, None, None);
                    }
                    loop {
                        c = self.nextc();
                        if !(i32::from(b'0') <= c && c < i32::from(b'8')) {
                            break;
                        }
                    }
                    if c != i32::from(b'_') {
                        break;
                    }
                }
                if is_digit(c) {
                    let k = self.syntaxerror(format!("invalid digit '{}' in octal literal", ch(c)));
                    return self.make(k, None, None, None);
                }
                if !self.verify_end_of_number(c, "octal") {
                    return self.error_token();
                }
                self.backup(c);
                return self.make(NUMBER, self.start, Some(self.cur), None);
            } else if c == i32::from(b'b') || c == i32::from(b'B') {
                c = self.nextc();
                loop {
                    if c == i32::from(b'_') {
                        c = self.nextc();
                    }
                    if c != i32::from(b'0') && c != i32::from(b'1') {
                        if is_digit(c) {
                            let k = self.syntaxerror(format!(
                                "invalid digit '{}' in binary literal",
                                ch(c)
                            ));
                            return self.make(k, None, None, None);
                        }
                        self.backup(c);
                        let k = self.syntaxerror("invalid binary literal".to_owned());
                        return self.make(k, None, None, None);
                    }
                    loop {
                        c = self.nextc();
                        if c != i32::from(b'0') && c != i32::from(b'1') {
                            break;
                        }
                    }
                    if c != i32::from(b'_') {
                        break;
                    }
                }
                if is_digit(c) {
                    let k =
                        self.syntaxerror(format!("invalid digit '{}' in binary literal", ch(c)));
                    return self.make(k, None, None, None);
                }
                if !self.verify_end_of_number(c, "binary") {
                    return self.error_token();
                }
                self.backup(c);
                return self.make(NUMBER, self.start, Some(self.cur), None);
            } else {
                let mut nonzero = false;
                // Maybe old-style octal; in any case, allow '0' as a literal.
                loop {
                    if c == i32::from(b'_') {
                        c = self.nextc();
                        if !is_digit(c) {
                            self.backup(c);
                            let k = self.syntaxerror("invalid decimal literal".to_owned());
                            return self.make(k, None, None, None);
                        }
                    }
                    if c != i32::from(b'0') {
                        break;
                    }
                    c = self.nextc();
                }
                let zeros_end = self.cur;
                if is_digit(c) {
                    nonzero = true;
                    c = self.decimal_tail();
                    if c == 0 {
                        return self.error_token();
                    }
                }
                if c == i32::from(b'.') {
                    c = self.nextc();
                    at = At::Fraction;
                } else if c == i32::from(b'e') || c == i32::from(b'E') {
                    at = At::Exponent;
                } else if c == i32::from(b'j') || c == i32::from(b'J') {
                    at = At::Imaginary;
                } else if nonzero {
                    // Old-style octal: now disallowed.
                    self.backup(c);
                    let start = self.start.unwrap_or(0);
                    let k = self.syntaxerror_range(
                        "leading zeros in decimal integer literals are not permitted; use an 0o prefix for octal integers"
                            .to_owned(),
                        (start + 1 - self.line_start) as i32,
                        (zeros_end - self.line_start) as i32,
                    );
                    return self.make(k, None, None, None);
                } else {
                    if !self.verify_end_of_number(c, "decimal") {
                        return self.error_token();
                    }
                    self.backup(c);
                    return self.make(NUMBER, self.start, Some(self.cur), None);
                }
            }
        } else {
            // Decimal.
            c = self.decimal_tail();
            if c == 0 {
                return self.error_token();
            }
            if c == i32::from(b'.') {
                c = self.nextc();
                at = At::Fraction;
            } else {
                at = At::AfterInt;
            }
        }

        if at == At::Fraction {
            if is_digit(c) {
                c = self.decimal_tail();
                if c == 0 {
                    return self.error_token();
                }
            }
            at = At::AfterInt;
        }
        if at == At::AfterInt && (c == i32::from(b'e') || c == i32::from(b'E')) {
            at = At::Exponent;
        }
        if at == At::Exponent {
            let e = c;
            c = self.nextc();
            if c == i32::from(b'+') || c == i32::from(b'-') {
                c = self.nextc();
                if !is_digit(c) {
                    self.backup(c);
                    let k = self.syntaxerror("invalid decimal literal".to_owned());
                    return self.make(k, None, None, None);
                }
            } else if !is_digit(c) {
                self.backup(c);
                if !self.verify_end_of_number(e, "decimal") {
                    return self.error_token();
                }
                self.backup(e);
                return self.make(NUMBER, self.start, Some(self.cur), None);
            }
            c = self.decimal_tail();
            if c == 0 {
                return self.error_token();
            }
            at = At::AfterInt;
        }
        if at == At::Imaginary
            || (at == At::AfterInt && (c == i32::from(b'j') || c == i32::from(b'J')))
        {
            c = self.nextc();
            if !self.verify_end_of_number(c, "imaginary") {
                return self.error_token();
            }
        } else if !self.verify_end_of_number(c, "decimal") {
            return self.error_token();
        }
        self.backup(c);
        self.make(NUMBER, self.start, Some(self.cur), None)
    }

    /// The `f_string_quote:` branch: an f-string or t-string start.
    fn fstring_start(&mut self, quote: i32, tok_start: usize) -> Token {
        let mut quote_size = 1;
        self.first_lineno = self.lineno;
        self.multi_line_start = self.line_start;
        let after_quote = self.nextc();
        if after_quote == quote {
            let after_after_quote = self.nextc();
            if after_after_quote == quote {
                quote_size = 3;
            } else {
                self.backup(after_after_quote);
                self.backup(after_quote);
            }
        }
        if after_quote != quote {
            self.backup(after_quote);
        }
        let (p_start, p_end) = (self.start, Some(self.cur));
        if self.mode_index + 1 >= MAXFSTRINGLEVEL {
            let k = self.syntaxerror("too many nested f-strings or t-strings".to_owned());
            return self.make(k, p_start, p_end, None);
        }
        self.mode_index += 1;
        let first = self.at(tok_start);
        let second = lower(self.at(tok_start + 1));
        let (raw, kind) = match first {
            b'T' | b't' => (second == b'r', StringKind::T),
            b'F' | b'f' => (second == b'r', StringKind::F),
            _ => (
                true,
                if second == b't' {
                    StringKind::T
                } else {
                    StringKind::F
                },
            ),
        };
        self.modes[self.mode_index] = Mode {
            kind: ModeKind::FString,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: -1,
            quote: quote as u8,
            quote_size,
            raw,
            start: tok_start,
            multi_line_start: self.line_start,
            first_line: self.lineno,
            last_expr_start: None,
            in_debug: false,
            in_format_spec: false,
            string_kind: kind,
        };
        let k = if kind == StringKind::T {
            TSTRING_START
        } else {
            FSTRING_START
        };
        self.make(k, p_start, p_end, None)
    }

    /// The `letter_quote:` branch: a string literal.
    fn string(&mut self, quote: i32, tok_start: usize) -> Token {
        let mut quote_size = 1;
        let mut end_quote_size = 0;
        let mut has_escaped_quote = false;
        self.first_lineno = self.lineno;
        self.multi_line_start = self.line_start;
        let mut c = self.nextc();
        if c == quote {
            c = self.nextc();
            if c == quote {
                quote_size = 3;
            } else {
                end_quote_size = 1; // empty string found
            }
        }
        if c != quote {
            self.backup(c);
        }
        while end_quote_size != quote_size {
            c = self.nextc();
            if self.done == Done::Error {
                return self.error_token();
            }
            if c == EOF || (quote_size == 1 && c == i32::from(b'\n')) {
                // Report the error from the initial quote character.
                self.cur = tok_start + 1;
                self.line_start = self.multi_line_start;
                let start = self.lineno;
                self.lineno = self.first_lineno;
                if self.mode_index > 0 {
                    let m = self.modes[self.mode_index];
                    if i32::from(m.quote) == quote && m.quote_size == quote_size {
                        let k = self
                            .syntaxerror(format!("{}-string: expecting '}}'", m.string_prefix()));
                        return self.make(k, None, None, None);
                    }
                }
                if quote_size == 3 {
                    self.syntaxerror(format!(
                        "unterminated triple-quoted string literal (detected at line {start})"
                    ));
                    if c != i32::from(b'\n') {
                        self.done = Done::Eofs;
                    }
                    return self.error_token();
                }
                if has_escaped_quote {
                    self.syntaxerror(format!(
                        "unterminated string literal (detected at line {start}); perhaps you escaped the end quote?"
                    ));
                } else {
                    self.syntaxerror(format!(
                        "unterminated string literal (detected at line {start})"
                    ));
                }
                if c != i32::from(b'\n') {
                    self.done = Done::Eols;
                }
                return self.error_token();
            }
            if c == quote {
                end_quote_size += 1;
            } else {
                end_quote_size = 0;
                if c == i32::from(b'\\') {
                    c = self.nextc(); // skip escaped char
                    if c == quote {
                        has_escaped_quote = true;
                    }
                    if c == i32::from(b'\r') {
                        self.nextc();
                    }
                }
            }
        }
        self.make(STRING, self.start, Some(self.cur), None)
    }

    /// The punctuation tail of `tok_get_normal_mode`.
    fn punctuation(&mut self, c: i32, cm: usize) -> Token {
        let mut metadata = None;
        let is_punct = c == i32::from(b':')
            || c == i32::from(b'}')
            || c == i32::from(b'!')
            || c == i32::from(b'{');
        if is_punct && self.mode_index > 0 && self.modes[cm].inside_expr() {
            let m = self.modes[cm];
            let cursor = m.curly_bracket_depth - i32::from(c != i32::from(b'{'));
            let cursor_in_format_with_debug = cursor == 1 && (m.in_debug || m.in_format_spec);
            let cursor_valid = cursor == 0 || cursor_in_format_with_debug;
            if cursor_valid && c != i32::from(b'{') {
                metadata = self.ftstring_expr(cm);
            }
            if c == i32::from(b':') && cursor == m.curly_bracket_expr_start_depth {
                self.modes[cm].kind = ModeKind::FString;
                self.modes[cm].in_format_spec = true;
                return self.make(one_char(c), self.start, Some(self.cur), metadata);
            }
        }

        // Check for two-character token.
        {
            let c2 = self.nextc();
            let mut current_token = two_chars(c, c2);
            if c == i32::from(b'<') && c2 == i32::from(b'>') && !self.barry_as_bdfl {
                current_token = OP;
            }
            if current_token != OP {
                let c3 = self.nextc();
                let current_token3 = three_chars(c, c2, c3);
                if current_token3 != OP {
                    current_token = current_token3;
                } else {
                    self.backup(c3);
                }
                return self.make(current_token, self.start, Some(self.cur), metadata);
            }
            self.backup(c2);
        }

        // Keep track of parentheses nesting level.
        let b = c as u8;
        match b {
            b'(' | b'[' | b'{' => {
                if self.level >= MAXLEVEL {
                    let k = self.syntaxerror("too many nested parentheses".to_owned());
                    return self.make(k, None, None, metadata);
                }
                let start = self.start.unwrap_or(0);
                self.parenstack[self.level] = b;
                self.parenlinenostack[self.level] = self.lineno;
                self.parencolstack[self.level] = (start - self.line_start) as i32;
                self.level += 1;
                if self.mode_index > 0 {
                    self.modes[cm].curly_bracket_depth += 1;
                }
            }
            b')' | b']' | b'}' => {
                if self.mode_index > 0 && self.modes[cm].curly_bracket_depth == 0 && b == b'}' {
                    let p = self.modes[self.mode_index].string_prefix();
                    let k = self.syntaxerror(format!("{p}-string: single '}}' is not allowed"));
                    return self.make(k, None, None, metadata);
                }
                if self.level == 0 {
                    let k = self.syntaxerror(format!("unmatched '{}'", b as char));
                    return self.make(k, None, None, metadata);
                }
                self.level -= 1;
                let opening = self.parenstack[self.level];
                if !((opening == b'(' && b == b')')
                    || (opening == b'[' && b == b']')
                    || (opening == b'{' && b == b'}'))
                {
                    if self.mode_index > 0 && opening == b'{' {
                        let previous_bracket = self.modes[cm].curly_bracket_depth - 1;
                        if previous_bracket == self.modes[cm].curly_bracket_expr_start_depth {
                            let p = self.modes[self.mode_index].string_prefix();
                            let k =
                                self.syntaxerror(format!("{p}-string: unmatched '{}'", b as char));
                            return self.make(k, None, None, metadata);
                        }
                    }
                    let k = if self.parenlinenostack[self.level] != self.lineno {
                        self.syntaxerror(format!(
                            "closing parenthesis '{}' does not match opening parenthesis '{}' on line {}",
                            b as char, opening as char, self.parenlinenostack[self.level]
                        ))
                    } else {
                        self.syntaxerror(format!(
                            "closing parenthesis '{}' does not match opening parenthesis '{}'",
                            b as char, opening as char
                        ))
                    };
                    return self.make(k, None, None, metadata);
                }
                if self.mode_index > 0 {
                    self.modes[cm].curly_bracket_depth -= 1;
                    if self.modes[cm].curly_bracket_depth < 0 {
                        let p = self.modes[self.mode_index].string_prefix();
                        let k = self.syntaxerror(format!("{p}-string: unmatched '{}'", b as char));
                        return self.make(k, None, None, metadata);
                    }
                    let m = &mut self.modes[cm];
                    if b == b'}' && m.curly_bracket_depth == m.curly_bracket_expr_start_depth {
                        m.curly_bracket_expr_start_depth -= 1;
                        m.kind = ModeKind::FString;
                        m.in_format_spec = false;
                        m.in_debug = false;
                    }
                }
            }
            _ => {}
        }

        if !unicode::is_printable(c as u32) {
            let k = self.syntaxerror(format!("invalid non-printable character U+{c:04X}"));
            return self.make(k, None, None, metadata);
        }

        if c == i32::from(b'=') && self.modes[cm].inside_expr_at_top() {
            self.modes[cm].in_debug = true;
        }

        self.make(one_char(c), self.start, Some(self.cur), metadata)
    }

    /// `tok_get_fstring_mode`.
    fn get_fstring_mode(&mut self, cm: usize) -> Token {
        let mut end_quote_size = 0;
        let mut unicode_escape = false;

        self.start = Some(self.cur);
        self.first_lineno = self.lineno;
        self.starting_col_offset = self.col_offset;

        // If we start with a bracket, we defer to the normal mode as there is
        // nothing for us to tokenize before it.
        let start_char = self.nextc();
        if start_char == i32::from(b'{') {
            let peek1 = self.nextc();
            self.backup(peek1);
            if peek1 != i32::from(b'{') {
                self.modes[cm].last_expr_start = Some(self.cur);
            }
            self.backup(start_char);
            if peek1 != i32::from(b'{') {
                self.modes[cm].curly_bracket_expr_start_depth += 1;
                if self.modes[cm].curly_bracket_expr_start_depth >= MAX_EXPR_NESTING {
                    let p = self.modes[self.mode_index].string_prefix();
                    let k = self.syntaxerror(format!("{p}-string: expressions nested too deeply"));
                    return self.make(k, None, None, None);
                }
                let top = self.mode_index;
                self.modes[top].kind = ModeKind::Regular;
                return self.get_normal_mode(cm);
            }
        } else {
            self.backup(start_char);
        }

        // Check if we are at the end of the string.
        let mut at_end = true;
        for _ in 0..self.modes[cm].quote_size {
            let q = self.nextc();
            if q != i32::from(self.modes[cm].quote) {
                self.backup(q);
                at_end = false;
                break;
            }
        }
        if at_end {
            let k = self.modes[cm].end();
            let (s, e) = (self.start, Some(self.cur));
            self.mode_index -= 1;
            return self.make(k, s, e, None);
        }

        // f_string_middle:
        self.multi_line_start = self.line_start;
        while end_quote_size != self.modes[cm].quote_size {
            let c = self.nextc();
            if self.done == Done::Error {
                return self.error_token();
            }
            let m = self.modes[cm];
            let in_format_spec = m.in_format_spec && m.inside_expr();

            if c == EOF || (m.quote_size == 1 && c == i32::from(b'\n')) {
                // A newline in a format spec ends it: back to the regular mode.
                if in_format_spec && c == i32::from(b'\n') {
                    if m.quote_size == 1 {
                        let p = self.modes[self.mode_index].string_prefix();
                        let k = self.syntaxerror(format!(
                            "{p}-string: newlines are not allowed in format specifiers for single quoted {p}-strings"
                        ));
                        return self.make(k, None, None, None);
                    }
                    self.backup(c);
                    let top = self.mode_index;
                    self.modes[top].kind = ModeKind::Regular;
                    self.modes[cm].in_format_spec = false;
                    return self.make(m.middle(), self.start, Some(self.cur), None);
                }

                // Report the error from the initial quote character.
                self.cur = m.start + 1;
                self.line_start = m.multi_line_start;
                let start = self.lineno;
                self.lineno = self.modes[self.mode_index].first_line;
                let p = self.modes[self.mode_index].string_prefix();
                if m.quote_size == 3 {
                    self.syntaxerror(format!(
                        "unterminated triple-quoted {p}-string literal (detected at line {start})"
                    ));
                    if c != i32::from(b'\n') {
                        self.done = Done::Eofs;
                    }
                    return self.error_token();
                }
                let k = self.syntaxerror(format!(
                    "unterminated {p}-string literal (detected at line {start})"
                ));
                return self.make(k, None, None, None);
            }

            if c == i32::from(m.quote) {
                end_quote_size += 1;
                continue;
            }
            end_quote_size = 0;

            if c == i32::from(b'{') {
                let peek = self.nextc();
                let (p_start, p_end);
                if peek != i32::from(b'{') || in_format_spec {
                    self.backup(peek);
                    self.modes[cm].last_expr_start = Some(self.cur);
                    self.backup(c);
                    self.modes[cm].curly_bracket_expr_start_depth += 1;
                    if self.modes[cm].curly_bracket_expr_start_depth >= MAX_EXPR_NESTING {
                        let p = self.modes[self.mode_index].string_prefix();
                        let k =
                            self.syntaxerror(format!("{p}-string: expressions nested too deeply"));
                        return self.make(k, None, None, None);
                    }
                    let top = self.mode_index;
                    self.modes[top].kind = ModeKind::Regular;
                    self.modes[cm].in_format_spec = false;
                    p_start = self.start;
                    p_end = Some(self.cur);
                } else {
                    p_start = self.start;
                    p_end = Some(self.cur - 1);
                }
                return self.make(m.middle(), p_start, p_end, None);
            } else if c == i32::from(b'}') {
                if unicode_escape {
                    return self.make(m.middle(), self.start, Some(self.cur), None);
                }
                let peek = self.nextc();
                let cursor = m.curly_bracket_depth;
                let (p_start, p_end);
                if peek == i32::from(b'}') && !in_format_spec && cursor == 0 {
                    p_start = self.start;
                    p_end = Some(self.cur - 1);
                } else {
                    self.backup(peek);
                    self.backup(c);
                    let top = self.mode_index;
                    self.modes[top].kind = ModeKind::Regular;
                    self.modes[cm].in_format_spec = false;
                    p_start = self.start;
                    p_end = Some(self.cur);
                }
                return self.make(m.middle(), p_start, p_end, None);
            } else if c == i32::from(b'\\') {
                let mut peek = self.nextc();
                if peek == i32::from(b'\r') {
                    peek = self.nextc();
                }
                // A backslash right before a curly brace: give the brace back to
                // the loop.
                if peek == i32::from(b'{') || peek == i32::from(b'}') {
                    if !m.raw && self.warn_invalid_escape_sequence(peek) != 0 {
                        return self.error_token();
                    }
                    self.backup(peek);
                    continue;
                }
                if !m.raw && peek == i32::from(b'N') {
                    // Named unicode escapes (\N{BULLET}).
                    peek = self.nextc();
                    if peek == i32::from(b'{') {
                        unicode_escape = true;
                    } else {
                        self.backup(peek);
                    }
                }
            }
        }

        // Back up the quotes to emit a final middle token; the end token takes
        // them on the next call.
        for _ in 0..self.modes[cm].quote_size {
            let q = i32::from(self.modes[cm].quote);
            self.backup(q);
        }
        let k = self.modes[cm].middle();
        self.make(k, self.start, Some(self.cur), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::tokens::{EQUAL, LPAR, RPAR};

    fn kinds(src: &str) -> Vec<i32> {
        let mut lx = Lexer::new(src, "<t>");
        let mut out = Vec::new();
        loop {
            let t = lx.next_token();
            out.push(t.kind);
            if t.kind == ENDMARKER || t.kind == ERRORTOKEN {
                return out;
            }
        }
    }

    #[test]
    fn simple_statement() {
        assert_eq!(
            kinds("x = (1)"),
            vec![NAME, EQUAL, LPAR, NUMBER, RPAR, NEWLINE, ENDMARKER]
        );
    }

    #[test]
    fn translate() {
        assert_eq!(translate_newlines(b"a\r\nb\rc"), b"a\nb\nc\n");
        assert_eq!(translate_newlines(b""), b"");
        assert_eq!(translate_newlines(b"a\r"), b"a\n");
        assert_eq!(translate_newlines(b"a\0b"), b"a\n"); // a C string ends at NUL
    }

    #[test]
    fn unterminated_string() {
        let mut lx = Lexer::new("'abc\n", "a/b.py");
        let t = lx.next_token();
        assert_eq!(t.kind, ERRORTOKEN);
        assert_eq!(
            lx.err.as_ref().map(ToString::to_string).as_deref(),
            Some("unterminated string literal (detected at line 1) (b.py, line 1)")
        );
    }
}
