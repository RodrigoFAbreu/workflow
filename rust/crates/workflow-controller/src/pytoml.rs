// SPDX-License-Identifier: MIT
// SPDX-FileCopyrightText: 2021 Taneli Hukkinen
// Licensed to PSF under a Contributor Agreement.
//
// Derived from CPython 3.14.10, Lib/tomllib/_parser.py and Lib/tomllib/_re.py,
// Copyright (c) 2001 Python Software Foundation; All Rights Reserved.

//! Port of CPython 3.14's `tomllib` (D-032): [`loads`] gives the [`Value`] and the error texts of
//! `tomllib.loads`.
//!
//! The functions have the names and the order of `_parser.py`, then of `_re.py`. Positions are byte
//! offsets into the source; `Parser::error` turns them into Python's code points. `load` (a file),
//! `parse_float` and the free-form arguments of `TOMLDecodeError` have no caller and are left out.
//!
//! Differences from Python, all for documents no tool writes:
//! - tables and arrays nested deeper than `MAX_READ_DEPTH` levels, which dotted keys can reach,
//!   are refused ([`TomlError::OutOfDomain`], as D-011 does for JSON);
//! - Python's `RecursionError` depends on how deep its caller already is. [`TomlError::Recursion`]
//!   comes where Python raises it for a caller at module level (497 nested arrays).

use std::collections::{HashMap, HashSet};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::py_int_from_str;
use workflow_core::pyfmt::py_repr_str;
use workflow_core::pyjson::MAX_READ_DEPTH;

use crate::pynum::float_from_str;
use crate::value::{Temporal, Value};

/// `sys.getrecursionlimit()`.
const RECURSION_LIMIT: usize = 1000;
/// `MAX_KEY_PARTS`
const MAX_KEY_PARTS: usize = RECURSION_LIMIT;

/// `ILLEGAL_BASIC_STR_CHARS`, `ILLEGAL_LITERAL_STR_CHARS` and `ILLEGAL_COMMENT_CHARS`:
/// `ASCII_CTRL` without the tab.
fn illegal_in_line(b: u8) -> bool {
    b.is_ascii_control() && b != b'\t'
}

/// `ILLEGAL_MULTILINE_BASIC_STR_CHARS` and `ILLEGAL_MULTILINE_LITERAL_STR_CHARS`.
fn illegal_in_multiline(b: u8) -> bool {
    illegal_in_line(b) && b != b'\n'
}

/// `TOML_WS`
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

/// `TOML_WS_AND_NEWLINE`
fn is_ws_or_newline(b: u8) -> bool {
    is_ws(b) || b == b'\n'
}

/// `BARE_KEY_CHARS`
fn is_bare_key(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

/// Why `tomllib.loads` gave no value. Each text is `str(exc)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TomlError {
    /// `tomllib.TOMLDecodeError`, with its "(at line N, column M)" or "(at end of document)".
    Decode(String),
    /// A plain `ValueError`: an integer over the 4300-digit limit. `except TOMLDecodeError` does
    /// not catch it.
    Value(String),
    /// `RecursionError`: nesting, or a key of more than 1000 parts.
    Recursion(String),
    /// Python reads the document, the port refuses it.
    OutOfDomain(String),
}

impl TomlError {
    /// The Python class name.
    pub fn class_name(&self) -> &'static str {
        match self {
            TomlError::Decode(_) => "TOMLDecodeError",
            TomlError::Value(_) | TomlError::OutOfDomain(_) => "ValueError",
            TomlError::Recursion(_) => "RecursionError",
        }
    }

    /// `str(exc)`.
    pub fn message(&self) -> &str {
        match self {
            TomlError::Decode(m)
            | TomlError::Value(m)
            | TomlError::Recursion(m)
            | TomlError::OutOfDomain(m) => m,
        }
    }
}

impl std::fmt::Display for TomlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for TomlError {}

impl From<TomlError> for WorkflowError {
    fn from(e: TomlError) -> Self {
        match e {
            TomlError::OutOfDomain(m) => WorkflowError::domain_refusal("D-011", m),
            e => WorkflowError::stdlib(e.class_name(), e.message()),
        }
    }
}

type Key = Vec<String>;
type Table = Vec<(String, Value)>;
type Result<T> = std::result::Result<T, TomlError>;

/// A parsed value: the position after it, the value and how many containers deep it is.
type Parsed = (usize, Value, usize);

/// `tomllib.loads(s)`: a [`Value::Dict`].
pub fn loads(s: &str) -> Result<Value> {
    let src = s.replace("\r\n", "\n");
    let p = Parser {
        src: &src,
        b: src.as_bytes(),
    };
    let mut pos = 0;
    let mut out = Output::default();
    let mut header = Key::new();

    // Parse one statement at a time (typically means one line in TOML source)
    loop {
        // 1. Skip line leading whitespace
        pos = p.skip_chars(pos, is_ws);

        // 2. Parse rules
        match p.b.get(pos) {
            None => break,
            Some(b'\n') => {
                pos += 1;
                continue;
            }
            Some(&c) if is_bare_key(c) || matches!(c, b'"' | b'\'') => {
                pos = p.key_value_rule(pos, &mut out, &header)?;
                pos = p.skip_chars(pos, is_ws);
            }
            Some(b'[') => {
                out.flags.finalize_pending();
                (pos, header) = if p.b.get(pos + 1) == Some(&b'[') {
                    p.create_list_rule(pos, &mut out)?
                } else {
                    p.create_dict_rule(pos, &mut out)?
                };
                pos = p.skip_chars(pos, is_ws);
            }
            Some(b'#') => {}
            Some(_) => return Err(p.error("Invalid statement", pos)),
        }

        // 3. Skip comment
        pos = p.skip_comment(pos)?;

        // 4. Expect end of line or end of file
        match p.b.get(pos) {
            None => break,
            Some(b'\n') => pos += 1,
            Some(_) => {
                return Err(p.error("Expected newline or end of document after a statement", pos))
            }
        }
    }
    Ok(Value::Dict(out.data.dict))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Flag {
    /// Marks an immutable namespace (inline array or inline table).
    Frozen,
    /// Marks a nest that has been explicitly created and can no longer be opened using the
    /// "[table]" syntax.
    ExplicitNest,
}

/// Flags that map to parsed keys/namespaces.
#[derive(Default)]
struct Flags {
    /// The nodes of `_flags`, by index: the nested dicts would recurse when dropped. A node that
    /// `unset_all` cut off stays, unreachable.
    nodes: Vec<FlagNode>,
    root: HashMap<String, usize>,
    pending_flags: HashSet<(Key, Flag)>,
}

#[derive(Default)]
struct FlagNode {
    flags: HashSet<Flag>,
    recursive_flags: HashSet<Flag>,
    nested: HashMap<String, usize>,
}

impl Flags {
    fn add_pending(&mut self, key: Key, flag: Flag) {
        self.pending_flags.insert((key, flag));
    }

    fn finalize_pending(&mut self) {
        for (key, flag) in std::mem::take(&mut self.pending_flags) {
            self.set(&key, flag, false);
        }
    }

    /// The `nested` dict of a node, or the outermost one.
    fn nested(&self, node: Option<usize>) -> &HashMap<String, usize> {
        node.map_or(&self.root, |i| &self.nodes[i].nested)
    }

    fn nested_mut(&mut self, node: Option<usize>) -> &mut HashMap<String, usize> {
        match node {
            Some(i) => &mut self.nodes[i].nested,
            None => &mut self.root,
        }
    }

    fn unset_all(&mut self, key: &[String]) {
        let Some((stem, parent)) = key.split_last() else {
            return;
        };
        let mut cont = None;
        for k in parent {
            match self.nested(cont).get(k) {
                Some(&i) => cont = Some(i),
                None => return,
            }
        }
        self.nested_mut(cont).remove(stem);
    }

    fn set(&mut self, key: &[String], flag: Flag, recursive: bool) {
        let mut cont = None;
        for k in key {
            let next = match self.nested(cont).get(k) {
                Some(&i) => i,
                None => {
                    let i = self.nodes.len();
                    self.nodes.push(FlagNode::default());
                    self.nested_mut(cont).insert(k.clone(), i);
                    i
                }
            };
            cont = Some(next);
        }
        if let Some(i) = cont {
            let node = &mut self.nodes[i];
            if recursive {
                node.recursive_flags.insert(flag);
            } else {
                node.flags.insert(flag);
            }
        }
    }

    fn is(&self, key: &[String], flag: Flag) -> bool {
        // document root has no flags
        let Some((stem, parent)) = key.split_last() else {
            return false;
        };
        let mut cont = None;
        for k in parent {
            let Some(&i) = self.nested(cont).get(k) else {
                return false;
            };
            if self.nodes[i].recursive_flags.contains(&flag) {
                return true;
            }
            cont = Some(i);
        }
        self.nested(cont).get(stem).is_some_and(|&i| {
            let node = &self.nodes[i];
            node.flags.contains(&flag) || node.recursive_flags.contains(&flag)
        })
    }
}

/// Why a namespace could not be opened: Python's `KeyError`, or the depth limit.
enum NestError {
    Key,
    TooDeep,
}

#[derive(Default)]
struct NestedDict {
    /// The parsed content of the TOML document
    dict: Table,
}

impl NestedDict {
    /// The table behind `key`, created where it is missing, and its depth (the document is 1).
    fn get_or_create_nest(
        &mut self,
        key: &[String],
        access_lists: bool,
    ) -> std::result::Result<(&mut Table, usize), NestError> {
        let mut cont = &mut self.dict;
        let mut depth = 1;
        for k in key {
            depth += 1;
            let at = match cont.iter().position(|(name, _)| name == k) {
                Some(at) => at,
                None => {
                    if depth > MAX_READ_DEPTH {
                        return Err(NestError::TooDeep);
                    }
                    cont.push((k.clone(), Value::Dict(Table::new())));
                    cont.len() - 1
                }
            };
            cont = match &mut cont[at].1 {
                Value::Dict(table) => table,
                // An empty list is always an inline one, which its flag has refused before.
                Value::List(items) if access_lists => match items.last_mut() {
                    Some(Value::Dict(table)) => {
                        depth += 1;
                        table
                    }
                    _ => return Err(NestError::Key),
                },
                _ => return Err(NestError::Key),
            };
        }
        Ok((cont, depth))
    }

    fn append_nest_to_list(&mut self, key: &[String]) -> std::result::Result<(), NestError> {
        let (last_key, parent) = key.split_last().ok_or(NestError::Key)?;
        let (cont, depth) = self.get_or_create_nest(parent, true)?;
        if depth + 2 > MAX_READ_DEPTH {
            return Err(NestError::TooDeep);
        }
        let nest = Value::Dict(Table::new());
        match cont.iter_mut().find(|(name, _)| name == last_key) {
            Some((_, Value::List(list))) => list.push(nest),
            Some(_) => return Err(NestError::Key),
            None => cont.push((last_key.clone(), Value::List(vec![nest]))),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Output {
    data: NestedDict,
    flags: Flags,
}

/// `repr()` of a key, a tuple of `str`.
fn key_repr(key: &[String]) -> String {
    let parts: Vec<String> = key.iter().map(|k| py_repr_str(k)).collect();
    match parts.as_slice() {
        [one] => format!("({one},)"),
        parts => format!("({})", parts.join(", ")),
    }
}

fn too_deep() -> TomlError {
    TomlError::OutOfDomain(format!(
        "the TOML document nests deeper than {MAX_READ_DEPTH} levels, outside the parity domain (D-011), refused"
    ))
}

/// Python's check on entering a function: `frames` is the depth of the deepest call to come.
fn check_recursion(frames: usize) -> Result<()> {
    if frames > RECURSION_LIMIT {
        return Err(TomlError::Recursion(
            "maximum recursion depth exceeded".into(),
        ));
    }
    Ok(())
}

/// The frames below `parse_value` in a top-level pair: the caller's module, `loads`,
/// `key_value_rule` and `parse_key_value_pair`.
const PAIR_FRAME: usize = 4;

struct Parser<'a> {
    src: &'a str,
    b: &'a [u8],
}

impl Parser<'_> {
    /// `TOMLDecodeError(msg, doc, pos)`. A position past the end counts as the end.
    fn error(&self, msg: &str, pos: usize) -> TomlError {
        let place = if pos >= self.b.len() {
            "end of document".to_string()
        } else {
            let before = &self.src[..pos];
            let line = before.matches('\n').count() + 1;
            let start = before.rfind('\n').map_or(0, |i| i + 1);
            let column = before[start..].chars().count() + 1;
            format!("line {line}, column {column}")
        };
        TomlError::Decode(format!("{msg} (at {place})"))
    }

    fn starts_with(&self, text: &str, pos: usize) -> bool {
        self.b
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(text.as_bytes()))
    }

    fn skip_chars(&self, mut pos: usize, chars: fn(u8) -> bool) -> usize {
        while self.b.get(pos).is_some_and(|&c| chars(c)) {
            pos += 1;
        }
        pos
    }

    fn skip_until(
        &self,
        pos: usize,
        expect: &str,
        error_on: fn(u8) -> bool,
        error_on_eof: bool,
    ) -> Result<usize> {
        let new_pos = match self.src[pos..].find(expect) {
            Some(i) => pos + i,
            None if error_on_eof => {
                let msg = format!("Expected {}", py_repr_str(expect));
                return Err(self.error(&msg, self.b.len()));
            }
            None => self.b.len(),
        };
        match self.b[pos..new_pos].iter().position(|&c| error_on(c)) {
            Some(i) => {
                let found = char::from(self.b[pos + i]).to_string();
                let msg = format!("Found invalid character {}", py_repr_str(&found));
                Err(self.error(&msg, pos + i))
            }
            None => Ok(new_pos),
        }
    }

    fn skip_comment(&self, pos: usize) -> Result<usize> {
        if self.b.get(pos) == Some(&b'#') {
            return self.skip_until(pos + 1, "\n", illegal_in_line, false);
        }
        Ok(pos)
    }

    fn skip_comments_and_array_ws(&self, mut pos: usize) -> Result<usize> {
        loop {
            let pos_before_skip = pos;
            pos = self.skip_chars(pos, is_ws_or_newline);
            pos = self.skip_comment(pos)?;
            if pos == pos_before_skip {
                return Ok(pos);
            }
        }
    }

    /// The error of a namespace that cannot be opened.
    fn nest_error(&self, e: NestError, pos: usize) -> TomlError {
        match e {
            NestError::Key => self.error("Cannot overwrite a value", pos),
            NestError::TooDeep => too_deep(),
        }
    }

    fn create_dict_rule(&self, pos: usize, out: &mut Output) -> Result<(usize, Key)> {
        let pos = pos + 1; // Skip "["
        let pos = self.skip_chars(pos, is_ws);
        let (pos, key) = self.parse_key(pos)?;

        if out.flags.is(&key, Flag::ExplicitNest) || out.flags.is(&key, Flag::Frozen) {
            let msg = format!("Cannot declare {} twice", key_repr(&key));
            return Err(self.error(&msg, pos));
        }
        out.flags.set(&key, Flag::ExplicitNest, false);
        out.data
            .get_or_create_nest(&key, true)
            .map_err(|e| self.nest_error(e, pos))?;

        if !self.starts_with("]", pos) {
            return Err(self.error("Expected ']' at the end of a table declaration", pos));
        }
        Ok((pos + 1, key))
    }

    fn create_list_rule(&self, pos: usize, out: &mut Output) -> Result<(usize, Key)> {
        let pos = pos + 2; // Skip "[["
        let pos = self.skip_chars(pos, is_ws);
        let (pos, key) = self.parse_key(pos)?;

        if out.flags.is(&key, Flag::Frozen) {
            let msg = format!("Cannot mutate immutable namespace {}", key_repr(&key));
            return Err(self.error(&msg, pos));
        }
        // Free the namespace now that it points to another empty list item...
        out.flags.unset_all(&key);
        // ...but this key precisely is still prohibited from table declaration
        out.flags.set(&key, Flag::ExplicitNest, false);
        out.data
            .append_nest_to_list(&key)
            .map_err(|e| self.nest_error(e, pos))?;

        if !self.starts_with("]]", pos) {
            return Err(self.error("Expected ']]' at the end of an array declaration", pos));
        }
        Ok((pos + 2, key))
    }

    fn key_value_rule(&self, pos: usize, out: &mut Output, header: &[String]) -> Result<usize> {
        let (pos, key, value, value_depth) = self.parse_key_value_pair(pos, PAIR_FRAME)?;
        let full_key: Key = header.iter().chain(&key).cloned().collect();
        let abs_key_parent = &full_key[..full_key.len() - 1];

        for end in header.len() + 1..full_key.len() {
            let cont_key = &full_key[..end];
            // Check that dotted key syntax does not redefine an existing table
            if out.flags.is(cont_key, Flag::ExplicitNest) {
                let msg = format!("Cannot redefine namespace {}", key_repr(cont_key));
                return Err(self.error(&msg, pos));
            }
            // Containers in the relative path can't be opened with the table syntax or dotted
            // key/value syntax in following table sections.
            out.flags.add_pending(cont_key.to_vec(), Flag::ExplicitNest);
        }

        if out.flags.is(abs_key_parent, Flag::Frozen) {
            let msg = format!(
                "Cannot mutate immutable namespace {}",
                key_repr(abs_key_parent)
            );
            return Err(self.error(&msg, pos));
        }

        let (nest, depth) = out
            .data
            .get_or_create_nest(abs_key_parent, true)
            .map_err(|e| self.nest_error(e, pos))?;
        let key_stem = &full_key[full_key.len() - 1];
        if nest.iter().any(|(name, _)| name == key_stem) {
            return Err(self.error("Cannot overwrite a value", pos));
        }
        if depth + value_depth > MAX_READ_DEPTH {
            return Err(too_deep());
        }
        // Mark inline table and array namespaces recursively immutable
        if matches!(value, Value::Dict(_) | Value::List(_)) {
            out.flags.set(&full_key, Flag::Frozen, true);
        }
        nest.push((key_stem.clone(), value));
        Ok(pos)
    }

    /// The position after the pair, the key, the value and the value's depth.
    fn parse_key_value_pair(&self, pos: usize, frame: usize) -> Result<(usize, Key, Value, usize)> {
        check_recursion(frame + 3)?; // parse_key, parse_key_part, skip_chars
        let (pos, key) = self.parse_key(pos)?;
        if self.b.get(pos) != Some(&b'=') {
            return Err(self.error("Expected '=' after a key in a key/value pair", pos));
        }
        let pos = self.skip_chars(pos + 1, is_ws);
        let (pos, value, depth) = self.parse_value(pos, frame + 1)?;
        Ok((pos, key, value, depth))
    }

    fn parse_key(&self, pos: usize) -> Result<(usize, Key)> {
        let (mut pos, key_part) = self.parse_key_part(pos)?;
        let mut key = vec![key_part];
        pos = self.skip_chars(pos, is_ws);
        loop {
            if self.b.get(pos) != Some(&b'.') {
                return Ok((pos, key));
            }
            pos = self.skip_chars(pos + 1, is_ws);
            let (end, key_part) = self.parse_key_part(pos)?;
            key.push(key_part);
            if key.len() > MAX_KEY_PARTS {
                return Err(TomlError::Recursion(format!(
                    "TOML key has more than the allowed {MAX_KEY_PARTS} parts"
                )));
            }
            pos = self.skip_chars(end, is_ws);
        }
    }

    fn parse_key_part(&self, pos: usize) -> Result<(usize, String)> {
        match self.b.get(pos) {
            Some(&c) if is_bare_key(c) => {
                let end = self.skip_chars(pos, is_bare_key);
                Ok((end, self.src[pos..end].to_string()))
            }
            Some(b'\'') => self.parse_literal_str(pos),
            Some(b'"') => self.parse_one_line_basic_str(pos),
            _ => Err(self.error("Invalid initial character for a key part", pos)),
        }
    }

    fn parse_one_line_basic_str(&self, pos: usize) -> Result<(usize, String)> {
        self.parse_basic_str(pos + 1, false)
    }

    fn parse_array(&self, pos: usize, frame: usize) -> Result<Parsed> {
        check_recursion(frame + 2)?; // skip_comments_and_array_ws, skip_chars
        let mut array = Vec::new();
        let mut depth = 1;

        let mut pos = self.skip_comments_and_array_ws(pos + 1)?;
        if self.starts_with("]", pos) {
            return Ok((pos + 1, Value::List(array), depth));
        }
        loop {
            let (end, val, val_depth) = self.parse_value(pos, frame + 1)?;
            depth = depth.max(val_depth + 1);
            if depth > MAX_READ_DEPTH {
                return Err(too_deep());
            }
            array.push(val);
            pos = self.skip_comments_and_array_ws(end)?;

            match self.b.get(pos) {
                Some(b']') => return Ok((pos + 1, Value::List(array), depth)),
                Some(b',') => {}
                _ => return Err(self.error("Unclosed array", pos)),
            }
            pos = self.skip_comments_and_array_ws(pos + 1)?;
            if self.starts_with("]", pos) {
                return Ok((pos + 1, Value::List(array), depth));
            }
        }
    }

    fn parse_inline_table(&self, pos: usize, frame: usize) -> Result<Parsed> {
        let mut nested_dict = NestedDict::default();
        let mut flags = Flags::default();
        let mut depth = 1;

        let mut pos = self.skip_chars(pos + 1, is_ws);
        if self.starts_with("}", pos) {
            return Ok((pos + 1, Value::Dict(nested_dict.dict), depth));
        }
        loop {
            let (end, key, value, value_depth) = self.parse_key_value_pair(pos, frame + 1)?;
            pos = end;
            if flags.is(&key, Flag::Frozen) {
                let msg = format!("Cannot mutate immutable namespace {}", key_repr(&key));
                return Err(self.error(&msg, pos));
            }
            let (nest, nest_depth) = nested_dict
                .get_or_create_nest(&key[..key.len() - 1], false)
                .map_err(|e| self.nest_error(e, pos))?;
            let key_stem = &key[key.len() - 1];
            if nest.iter().any(|(name, _)| name == key_stem) {
                let msg = format!("Duplicate inline table key {}", py_repr_str(key_stem));
                return Err(self.error(&msg, pos));
            }
            depth = depth.max(nest_depth + value_depth);
            if depth > MAX_READ_DEPTH {
                return Err(too_deep());
            }
            let is_container = matches!(value, Value::Dict(_) | Value::List(_));
            nest.push((key_stem.clone(), value));
            pos = self.skip_chars(pos, is_ws);
            match self.b.get(pos) {
                Some(b'}') => return Ok((pos + 1, Value::Dict(nested_dict.dict), depth)),
                Some(b',') => {}
                _ => return Err(self.error("Unclosed inline table", pos)),
            }
            if is_container {
                flags.set(&key, Flag::Frozen, true);
            }
            pos = self.skip_chars(pos + 1, is_ws);
        }
    }

    /// The position after the escape at `pos` and what it stands for (nothing for a line ending
    /// backslash).
    fn parse_basic_str_escape(&self, pos: usize, multiline: bool) -> Result<(usize, Option<char>)> {
        let unescaped = |pos| Err(self.error("Unescaped '\\' in a string", pos));
        let Some(escape_id) = self.src[pos + 1..].chars().next() else {
            // `pos + 2` is past the end.
            return unescaped(self.b.len());
        };
        let mut pos = pos + 1 + escape_id.len_utf8();
        if multiline && matches!(escape_id, ' ' | '\t' | '\n') {
            // Skip whitespace until next non-whitespace character or end of the doc. Error if
            // non-whitespace is found before newline.
            if escape_id != '\n' {
                pos = self.skip_chars(pos, is_ws);
                match self.b.get(pos) {
                    None => return Ok((pos, None)),
                    Some(b'\n') => pos += 1,
                    Some(_) => return unescaped(pos),
                }
            }
            return Ok((self.skip_chars(pos, is_ws_or_newline), None));
        }
        let c = match escape_id {
            'u' => return self.parse_hex_char(pos, 4),
            'U' => return self.parse_hex_char(pos, 8),
            // BASIC_STR_ESCAPE_REPLACEMENTS
            'b' => '\u{8}',
            't' => '\t',
            'n' => '\n',
            'f' => '\u{c}',
            'r' => '\r',
            '"' => '"',
            '\\' => '\\',
            _ => return unescaped(pos),
        };
        Ok((pos, Some(c)))
    }

    fn parse_hex_char(&self, pos: usize, hex_len: usize) -> Result<(usize, Option<char>)> {
        let hex_int = self
            .src
            .get(pos..pos + hex_len)
            .filter(|hex| hex.bytes().all(|c| c.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .ok_or_else(|| self.error("Invalid hex value", pos))?;
        let pos = pos + hex_len;
        // `is_unicode_scalar_value`
        match char::from_u32(hex_int) {
            Some(c) => Ok((pos, Some(c))),
            None => Err(self.error("Escaped character is not a Unicode scalar value", pos)),
        }
    }

    fn parse_literal_str(&self, pos: usize) -> Result<(usize, String)> {
        let start_pos = pos + 1; // Skip starting apostrophe
        let pos = self.skip_until(start_pos, "'", illegal_in_line, true)?;
        Ok((pos + 1, self.src[start_pos..pos].to_string())) // Skip ending apostrophe
    }

    fn parse_multiline_str(&self, pos: usize, literal: bool) -> Result<(usize, String)> {
        let mut pos = pos + 3;
        if self.starts_with("\n", pos) {
            pos += 1;
        }

        let delim;
        let mut result;
        if literal {
            delim = '\'';
            let end_pos = self.skip_until(pos, "'''", illegal_in_multiline, true)?;
            result = self.src[pos..end_pos].to_string();
            pos = end_pos + 3;
        } else {
            delim = '"';
            (pos, result) = self.parse_basic_str(pos, true)?;
        }

        // Add at maximum two extra apostrophes/quotes if the end sequence is 4 or 5 chars long
        // instead of just 3.
        for _ in 0..2 {
            if self.b.get(pos).copied().map(char::from) != Some(delim) {
                break;
            }
            pos += 1;
            result.push(delim);
        }
        Ok((pos, result))
    }

    fn parse_basic_str(&self, mut pos: usize, multiline: bool) -> Result<(usize, String)> {
        let error_on = if multiline {
            illegal_in_multiline
        } else {
            illegal_in_line
        };
        let mut result = String::new();
        let mut start_pos = pos;
        loop {
            match self.b.get(pos) {
                None => return Err(self.error("Unterminated string", pos)),
                Some(b'"') => {
                    if !multiline {
                        return Ok((pos + 1, result + &self.src[start_pos..pos]));
                    }
                    if self.starts_with("\"\"\"", pos) {
                        return Ok((pos + 3, result + &self.src[start_pos..pos]));
                    }
                    pos += 1;
                }
                Some(b'\\') => {
                    result.push_str(&self.src[start_pos..pos]);
                    let (end, parsed_escape) = self.parse_basic_str_escape(pos, multiline)?;
                    result.extend(parsed_escape);
                    pos = end;
                    start_pos = pos;
                }
                Some(&c) if error_on(c) => {
                    let found = py_repr_str(&char::from(c).to_string());
                    return Err(self.error(&format!("Illegal character {found}"), pos));
                }
                Some(_) => pos += 1,
            }
        }
    }

    fn parse_value(&self, pos: usize, frame: usize) -> Result<Parsed> {
        check_recursion(frame)?;
        let text = |(pos, text)| (pos, Value::Str(text), 0);
        match self.b.get(pos) {
            // Basic strings
            Some(b'"') => {
                return if self.starts_with("\"\"\"", pos) {
                    self.parse_multiline_str(pos, false).map(text)
                } else {
                    self.parse_one_line_basic_str(pos).map(text)
                }
            }
            // Literal strings
            Some(b'\'') => {
                return if self.starts_with("'''", pos) {
                    self.parse_multiline_str(pos, true).map(text)
                } else {
                    self.parse_literal_str(pos).map(text)
                }
            }
            // Booleans
            Some(b't') if self.starts_with("true", pos) => {
                return Ok((pos + 4, Value::Bool(true), 0))
            }
            Some(b'f') if self.starts_with("false", pos) => {
                return Ok((pos + 5, Value::Bool(false), 0))
            }
            // Arrays
            Some(b'[') => return self.parse_array(pos, frame + 1),
            // Inline tables
            Some(b'{') => return self.parse_inline_table(pos, frame + 1),
            _ => {}
        }

        // Dates and times
        if let Some((end, datetime)) = match_datetime(self.b, pos) {
            return match match_to_datetime(datetime) {
                Some(value) => Ok((end, Value::Temporal(value), 0)),
                None => Err(self.error("Invalid date or datetime", pos)),
            };
        }
        if let Some((end, time)) = match_localtime(self.b, pos) {
            return Ok((end, Value::Temporal(match_to_localtime(time)), 0));
        }

        // Integers and "normal" floats. The regex will greedily match any type starting with a
        // decimal char, so needs to be located after handling of dates and times.
        if let Some((end, is_float)) = match_number(self.b, pos) {
            let number = match_to_number(&self.src[pos..end], is_float)?;
            return Ok((end, number, 0));
        }

        // Special floats
        for (word, x) in [
            ("inf", f64::INFINITY),
            ("nan", f64::NAN),
            ("-inf", f64::NEG_INFINITY),
            ("+inf", f64::INFINITY),
            ("-nan", f64::NAN),
            ("+nan", f64::NAN),
        ] {
            if self.starts_with(word, pos) {
                return Ok((pos + word.len(), Value::Float(x), 0));
            }
        }

        Err(self.error("Invalid value", pos))
    }
}

// ---- _re.py ----

/// The groups of `_TIME_RE_STR`.
struct TimeMatch {
    hour: u8,
    minute: u8,
    second: u8,
    microsecond: u32,
}

/// The groups of `RE_DATETIME`: year, month, day; then the time and its offset in minutes.
struct DateTimeMatch {
    date: (u16, u8, u8),
    time: Option<(TimeMatch, Option<i16>)>,
}

/// Two digits at `pos` with a value of `low..=high`.
fn two_digits(b: &[u8], pos: usize, low: u8, high: u8) -> Option<u8> {
    let pair = b.get(pos..pos + 2)?;
    if !pair.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = (pair[0] - b'0') * 10 + (pair[1] - b'0');
    (low..=high).contains(&n).then_some(n)
}

/// `RE_LOCALTIME.match(src, pos)`: the end of the match and its groups.
fn match_localtime(b: &[u8], pos: usize) -> Option<(usize, TimeMatch)> {
    let hour = two_digits(b, pos, 0, 23)?;
    let minute = two_digits(b, pos + 3, 0, 59)?;
    let second = two_digits(b, pos + 6, 0, 59)?;
    if b[pos + 2] != b':' || b[pos + 5] != b':' {
        return None;
    }
    let mut end = pos + 8;
    let mut microsecond = 0;
    if b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1;
        // Six digits count, `ljust(6, "0")`; the others are dropped.
        let mut scale = 100_000;
        while let Some(d) = b.get(end).filter(|d| d.is_ascii_digit()) {
            microsecond += u32::from(d - b'0') * scale;
            scale /= 10;
            end += 1;
        }
    }
    let time = TimeMatch {
        hour,
        minute,
        second,
        microsecond,
    };
    Some((end, time))
}

/// `RE_DATETIME.match(src, pos)`: the end of the match and its groups.
fn match_datetime(b: &[u8], pos: usize) -> Option<(usize, DateTimeMatch)> {
    let century = two_digits(b, pos, 0, 99)?;
    let year = u16::from(century) * 100 + u16::from(two_digits(b, pos + 2, 0, 99)?);
    let month = two_digits(b, pos + 5, 1, 12)?;
    let day = two_digits(b, pos + 8, 1, 31)?;
    if b[pos + 4] != b'-' || b[pos + 7] != b'-' {
        return None;
    }
    let date = (year, month, day);
    let end = pos + 10;
    let time = match b.get(end) {
        Some(b'T' | b't' | b' ') => match_localtime(b, end + 1),
        _ => None,
    };
    let Some((end, time)) = time else {
        return Some((end, DateTimeMatch { date, time: None }));
    };
    let (end, offset) = match b.get(end) {
        Some(b'Z' | b'z') => (end + 1, Some(0)),
        Some(&sign @ (b'+' | b'-')) => {
            let hours = two_digits(b, end + 1, 0, 23);
            let minutes = two_digits(b, end + 4, 0, 59);
            match (hours, b.get(end + 3), minutes) {
                (Some(h), Some(b':'), Some(m)) => {
                    let offset = i16::from(h) * 60 + i16::from(m);
                    (end + 6, Some(if sign == b'-' { -offset } else { offset }))
                }
                _ => (end, None),
            }
        }
        _ => (end, None),
    };
    let time = Some((time, offset));
    Some((end, DateTimeMatch { date, time }))
}

/// The end of `[digit](?:_?[digit])*` at `pos`, or `None` without a first digit.
fn match_digits(b: &[u8], pos: usize, digit: fn(&u8) -> bool) -> Option<usize> {
    let at = |i: usize| b.get(i).is_some_and(digit);
    if !at(pos) {
        return None;
    }
    let mut end = pos + 1;
    loop {
        if at(end) {
            end += 1;
        } else if b.get(end) == Some(&b'_') && at(end + 1) {
            end += 2;
        } else {
            return Some(end);
        }
    }
}

/// `RE_NUMBER.match(src, pos)`: the end of the match and whether `floatpart` is not empty.
fn match_number(b: &[u8], pos: usize) -> Option<(usize, bool)> {
    if b.get(pos) == Some(&b'0') {
        let digits = match b.get(pos + 1) {
            Some(b'x') => match_digits(b, pos + 2, u8::is_ascii_hexdigit),
            Some(b'b') => match_digits(b, pos + 2, |c| matches!(c, b'0' | b'1')),
            Some(b'o') => match_digits(b, pos + 2, |c| matches!(c, b'0'..=b'7')),
            _ => None,
        };
        if let Some(end) = digits {
            return Some((end, false));
        }
    }
    let start = pos + usize::from(matches!(b.get(pos), Some(b'+' | b'-')));
    let int_end = match b.get(start) {
        Some(b'0') => start + 1,
        _ => match_digits(b, start, u8::is_ascii_digit)?,
    };
    let mut end = int_end;
    if b.get(end) == Some(&b'.') {
        end = match_digits(b, end + 1, u8::is_ascii_digit).unwrap_or(end);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        end = match_digits(b, end + 1 + sign, u8::is_ascii_digit).unwrap_or(end);
    }
    Some((end, end != int_end))
}

/// `None` where `datetime` raises `ValueError`: the year 0, or a day the month does not have.
fn match_to_datetime(m: DateTimeMatch) -> Option<Temporal> {
    let (year, month, day) = m.date;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if year == 0 || day > days {
        return None;
    }
    Some(match m.time {
        None => Temporal::Date { year, month, day },
        Some((time, offset_minutes)) => Temporal::DateTime {
            year,
            month,
            day,
            hour: time.hour,
            minute: time.minute,
            second: time.second,
            microsecond: time.microsecond,
            offset_minutes,
        },
    })
}

fn match_to_localtime(m: TimeMatch) -> Temporal {
    Temporal::Time {
        hour: m.hour,
        minute: m.minute,
        second: m.second,
        microsecond: m.microsecond,
    }
}

fn match_to_number(text: &str, is_float: bool) -> Result<Value> {
    let value_error = |e: WorkflowError| TomlError::Value(e.message().to_string());
    if is_float {
        return float_from_str(text).map(Value::Float).map_err(value_error);
    }
    // `int(text, 0)`
    let radix = match text.as_bytes() {
        [b'0', b'x', ..] => 16,
        [b'0', b'o', ..] => 8,
        [b'0', b'b', ..] => 2,
        _ => {
            let n = py_int_from_str(text).map_err(value_error)?;
            let sign = if n.neg { "-" } else { "" };
            return Ok(Value::Int(format!("{sign}{}", n.digits)));
        }
    };
    Ok(Value::Int(decimal_of(&text[2..], radix)))
}

/// The decimal text of digits in base 2, 8 or 16 (with underscores). Python has no digit limit
/// for these bases.
fn decimal_of(digits: &str, radix: u32) -> String {
    const LIMB: u64 = 1_000_000_000;
    // Little-endian, base 10**9.
    let mut limbs = vec![0u64];
    for digit in digits.chars().filter_map(|c| c.to_digit(radix)) {
        let mut carry = u64::from(digit);
        for limb in &mut limbs {
            let t = *limb * u64::from(radix) + carry;
            *limb = t % LIMB;
            carry = t / LIMB;
        }
        if carry > 0 {
            limbs.push(carry);
        }
    }
    let mut text = String::new();
    for limb in limbs.iter().rev() {
        text.push_str(&format!("{limb:09}"));
    }
    match text.trim_start_matches('0') {
        "" => "0".to_string(),
        text => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repr(source: &str) -> String {
        loads(source).unwrap().py_repr().unwrap()
    }

    fn error(source: &str) -> String {
        loads(source).unwrap_err().to_string()
    }

    #[test]
    fn a_pyproject() {
        assert_eq!(
            repr("[project]\r\nname = \"x\" # c\r\nversion = '1.2.3'\r\n[[tool.a]]\r\nb.c = [1, 2.0,]\r\n"),
            "{'project': {'name': 'x', 'version': '1.2.3'}, 'tool': {'a': [{'b': {'c': [1, 2.0]}}]}}"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            repr("a = 1979-05-27\nb = 07:32:00.5\nc = 1979-05-27 07:32:00-07:30"),
            "{'a': datetime.date(1979, 5, 27), 'b': datetime.time(7, 32, 0, 500000), \
             'c': datetime.datetime(1979, 5, 27, 7, 32, tzinfo=datetime.timezone(datetime.timedelta(days=-1, seconds=59400)))}"
        );
        assert_eq!(
            error("a = 2023-02-29"),
            "Invalid date or datetime (at line 1, column 5)"
        );
    }

    #[test]
    fn errors() {
        assert_eq!(error("a = 1\né"), "Invalid statement (at line 2, column 1)");
        assert_eq!(error("a = "), "Invalid value (at end of document)");
        assert_eq!(
            error("[a]\n[a]"),
            "Cannot declare ('a',) twice (at line 2, column 3)"
        );
        let e = loads(&format!("a = {}", "1".repeat(4301))).unwrap_err();
        assert_eq!(e.class_name(), "ValueError");
        assert_eq!(WorkflowError::from(e).class(), "ValueError");
    }

    #[test]
    fn deep_documents_never_overflow_the_stack() {
        let arrays = |n: usize| format!("a = {}{}", "[".repeat(n), "]".repeat(n));
        assert!(loads(&arrays(497)).is_ok());
        for n in [498, 100_000] {
            assert_eq!(error(&arrays(n)), "maximum recursion depth exceeded");
        }
        let key = |n: usize| vec!["a"; n].join(".");
        assert!(loads(&format!("{} = 1", key(1000))).is_ok());
        assert_eq!(
            error(&format!("{} = 1", key(1001))),
            "TOML key has more than the allowed 1000 parts"
        );
        for source in [
            format!("{} = []", key(1000)),
            format!("[{}]\n{} = 1", key(900), key(900)),
            format!("a = {{{} = {{{} = 1}}}}", key(600), key(600)),
            format!("[[{}]]", key(1000)),
        ] {
            assert!(matches!(loads(&source), Err(TomlError::OutOfDomain(_))));
        }
    }
}
