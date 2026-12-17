use serde_json::{json, Map, Value};

use super::{BacklogFormatError, ParsedBacklog};

type FormatResult<T> = Result<T, BacklogFormatError>;

const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 2000;
const MAX_LINE_CHARS: usize = 1000;
const EMPTY_VALUE: &str = "empty value (an empty value is `null` in YAML)";
const EMPTY_ITEMS: &str = "`items:` has no item (write `items: []` for an empty backlog)";
const DASH_SPACE: &str = "exactly one space is required after `-`";
const BOM: &str = "a byte-order mark is not allowed";

mod letters;

/// The byte entry point checks encoding before checking the size or grammar.
pub fn parse_backlog_bytes(raw: &[u8]) -> FormatResult<ParsedBacklog> {
    if raw.starts_with(b"\xef\xbb\xbf") {
        return Err(BacklogFormatError::new(1, BOM));
    }
    let text = std::str::from_utf8(raw).map_err(|error| {
        let line = raw[..error.valid_up_to()]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            + 1;
        BacklogFormatError::new(line, "the file is not valid UTF-8")
    })?;
    parse_backlog(text)
}

fn bad_char(ch: u32) -> bool {
    match ch {
        0x0a | 0x20..=0x7e | 0x10000..=0x10ffff => false,
        0xa0..=0xd7ff => matches!(ch, 0x2028 | 0x2029),
        0xe000..=0xfffd => ch == 0xfeff,
        _ => true,
    }
}

fn char_name(ch: u32) -> String {
    match ch {
        13 => "a carriage return (LF line ends only)".into(),
        9 => "a tab character".into(),
        0xfeff => "U+FEFF (byte-order mark)".into(),
        _ => format!("the character U+{ch:04X}"),
    }
}

fn preflight<I: Iterator<Item = u32> + Clone>(
    byte_len: usize,
    rows: impl Iterator<Item = I>,
) -> FormatResult<usize> {
    if byte_len > MAX_BYTES {
        return Err(BacklogFormatError::new(1, "the file is over 256 KiB"));
    }
    // Keep at most one extra non-terminal row to detect the line limit.
    let mut rows: Vec<_> = rows.take(MAX_LINES + 2).collect();
    if rows.first().and_then(|row| row.clone().next()) == Some(0xfeff) {
        return Err(BacklogFormatError::new(1, BOM));
    }
    if rows.last().is_some_and(|row| row.clone().next().is_none()) {
        rows.pop();
    }
    if rows.len() > MAX_LINES {
        return Err(BacklogFormatError::new(
            MAX_LINES + 1,
            "the file is over 2000 lines",
        ));
    }
    for (i, row) in rows.iter().enumerate() {
        let line = i + 1;
        if row.clone().count() > MAX_LINE_CHARS {
            return Err(BacklogFormatError::new(
                line,
                "the line is over 1000 characters",
            ));
        }
        let mut last = None;
        for ch in row.clone() {
            if bad_char(ch) {
                return Err(BacklogFormatError::new(
                    line,
                    format!("{} is not allowed", char_name(ch)),
                ));
            }
            last = Some(ch);
        }
        if last == Some(u32::from(b' ')) {
            return Err(BacklogFormatError::new(line, "the line ends in a space"));
        }
    }
    Ok(rows.len())
}

/// Python's text entry point can receive surrogate code points, which are
/// forbidden by the grammar. Validate code points before constructing UTF-8.
pub fn parse_backlog_code_points(points: &[u32]) -> FormatResult<ParsedBacklog> {
    let len = points
        .iter()
        .map(|ch| match ch {
            0..=0x7f => 1,
            0x80..=0x7ff => 2,
            0x800..=0xffff => 3,
            _ => 4,
        })
        .sum();
    let rows = points.split(|&ch| ch == u32::from(b'\n'));
    let count = preflight(len, rows.map(|row| row.iter().copied()))?;
    let text: String = points
        .iter()
        .map(|&ch| char::from_u32(ch).expect("preflight checked code points"))
        .collect();
    parse_rows(text.split('\n').take(count), count)
}

pub fn parse_backlog(text: &str) -> FormatResult<ParsedBacklog> {
    let rows = text.split('\n');
    let count = preflight(
        text.len(),
        rows.clone().map(|row| row.chars().map(u32::from)),
    )?;
    parse_rows(rows.take(count), count)
}

fn is_quote(s: &str) -> bool {
    s.starts_with(['"', '\''])
}

pub(super) fn scan_quoted(s: &str, pos: usize, line: usize) -> FormatResult<(String, usize)> {
    let quote = s.as_bytes()[pos];
    let mut out = String::new();
    let mut i = pos + 1;
    let mut chars = s[i..].chars().peekable();
    while let Some(c) = chars.next() {
        i += c.len_utf8();
        if quote == b'"' && c == '\\' {
            let Some(next @ ('\\' | '"')) = chars.next() else {
                return Err(BacklogFormatError::new(
                    line,
                    r#"unknown escape in a double-quoted string (only \\ and \" exist)"#,
                ));
            };
            out.push(next);
            i += 1;
        } else if c as u32 == u32::from(quote) {
            if quote != b'\'' || chars.next_if_eq(&'\'').is_none() {
                return Ok((out, i));
            }
            out.push(c);
            i += 1;
        } else {
            out.push(c);
        }
    }
    Err(BacklogFormatError::new(line, "unterminated quoted string"))
}

fn check_plain(value: &str, line: usize, flow: bool) -> FormatResult<&str> {
    let error = |what| BacklogFormatError::new(line, what);
    let Some(first) = value.chars().next() else {
        return Err(error(EMPTY_VALUE));
    };
    if value != value.trim_matches(' ') {
        return Err(error("a space where none is allowed (exactly one space before a comment, none inside a flow list around the commas)"));
    }
    let indicator = match first {
        '&' => Some("an anchor"),
        '*' => Some("an alias"),
        '!' => Some("a tag"),
        '|' | '>' => Some("a block scalar"),
        '{' => Some("a flow mapping"),
        '%' | '@' | '`' => {
            return Err(BacklogFormatError::new(
                line,
                format!("the indicator `{first}` is not allowed; quote the value"),
            ));
        }
        _ => None,
    };
    if let Some(what) = indicator {
        return Err(BacklogFormatError::new(
            line,
            format!("{what} is not allowed; quote the value"),
        ));
    }
    if !letters::is_alpha(first) {
        return Err(error("a plain value must start with a letter; quote it"));
    }
    if matches!(
        value.to_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
    ) {
        return Err(BacklogFormatError::new(
            line,
            format!("`{value}` is a reserved word in YAML; quote it"),
        ));
    }
    if value.contains(": ") || value.ends_with(':') {
        return Err(error("a plain value cannot contain `: `; quote it"));
    }
    if value.contains(" #") {
        return Err(error("a plain value cannot contain ` #`; quote it"));
    }
    for ch in "[]{},".chars() {
        if value.contains(ch) {
            return Err(BacklogFormatError::new(
                line,
                format!("a plain value cannot contain `{ch}`; quote it"),
            ));
        }
    }
    if flow {
        for ch in ":?".chars() {
            if value.contains(ch) {
                return Err(BacklogFormatError::new(
                    line,
                    format!("a plain entry of a flow list cannot contain `{ch}`; quote it"),
                ));
            }
        }
    }
    Ok(value)
}

fn check_tail(tail: &str, line: usize) -> FormatResult<()> {
    if tail.is_empty() || tail.starts_with(" #") {
        return Ok(());
    }
    Err(BacklogFormatError::new(
        line,
        "unexpected text after the value (a comment is exactly one space then `#`)",
    ))
}

fn comment_start(s: &str) -> usize {
    s.find(" #").unwrap_or(s.len())
}

fn parse_scalar(s: &str, line: usize) -> FormatResult<String> {
    if is_quote(s) {
        let (value, end) = scan_quoted(s, 0, line)?;
        check_tail(&s[end..], line)?;
        return Ok(value);
    }
    if s.starts_with('[') {
        return Err(BacklogFormatError::new(
            line,
            "a flow list is only allowed for `depends_on`",
        ));
    }
    Ok(check_plain(&s[..comment_start(s)], line, false)?.to_owned())
}

fn parse_int(s: &str, line: usize) -> FormatResult<u32> {
    if is_quote(s) {
        return Err(BacklogFormatError::new(
            line,
            "a quoted number is not allowed here; write plain digits",
        ));
    }
    let token = &s[..comment_start(s)];
    if token == "0"
        || (!token.is_empty()
            && token.len() <= 6
            && !token.starts_with('0')
            && token.bytes().all(|b| b.is_ascii_digit()))
    {
        return Ok(token.parse().expect("at most six ASCII digits"));
    }
    Err(BacklogFormatError::new(
        line,
        "expected plain decimal digits (no sign, no leading zero, at most six digits)",
    ))
}

fn parse_flow_list(s: &str, line: usize) -> FormatResult<Vec<String>> {
    let Some(mut tail) = s.strip_prefix('[') else {
        return Err(BacklogFormatError::new(
            line,
            "`depends_on` takes `[]`, a one-line list `[a, b]`, or a block list",
        ));
    };
    if let Some(tail) = tail.strip_prefix(']') {
        check_tail(tail, line)?;
        return Ok(Vec::new());
    }
    let unterminated = || BacklogFormatError::new(line, "unterminated flow list");
    let mut out = Vec::new();
    loop {
        if tail.is_empty() {
            return Err(unterminated());
        }
        let (value, end) = if is_quote(tail) {
            scan_quoted(tail, 0, line)?
        } else {
            let end = tail.find([',', ']']).ok_or_else(unterminated)?;
            (check_plain(&tail[..end], line, true)?.to_owned(), end)
        };
        out.push(value);
        tail = &tail[end..];
        if tail.is_empty() {
            return Err(unterminated());
        }
        if let Some(rest) = tail.strip_prefix(']') {
            check_tail(rest, line)?;
            return Ok(out);
        }
        let Some(rest) = tail.strip_prefix(',') else {
            return Err(BacklogFormatError::new(
                line,
                "expected `,` or `]` in the flow list",
            ));
        };
        let Some(rest) = rest.strip_prefix(' ') else {
            return Err(BacklogFormatError::new(
                line,
                "a comma in a flow list is followed by exactly one space",
            ));
        };
        if rest.is_empty() || rest.starts_with([']', ' ', ',']) {
            return Err(BacklogFormatError::new(
                line,
                "an empty entry in a flow list is not allowed",
            ));
        }
        tail = rest;
    }
}

fn split_key(body: &str, line: usize) -> FormatResult<(&str, Option<&str>)> {
    if let Some((key, rest)) = body.split_once(':') {
        let mut bytes = key.bytes();
        if bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            if rest.is_empty() || rest.starts_with(" #") {
                return Ok((key, None));
            }
            if let Some(value) = rest.strip_prefix(' ') {
                if !value.is_empty() && !value.starts_with(' ') {
                    return Ok((key, Some(value)));
                }
            }
            return Err(BacklogFormatError::new(
                line,
                "exactly one space is required after `:`",
            ));
        }
    }
    Err(BacklogFormatError::new(line, "expected `key: value`"))
}

fn close_pending(pending: &mut Option<usize>, entries: usize) -> FormatResult<()> {
    if let Some(line) = pending.take().filter(|_| entries == 0) {
        return Err(BacklogFormatError::new(
            line,
            "`depends_on:` needs a block list or `[]` (an empty value is `null` in YAML)",
        ));
    }
    Ok(())
}

fn parse_rows<'a>(
    rows: impl Iterator<Item = &'a str>,
    count: usize,
) -> FormatResult<ParsedBacklog> {
    let mut data = Map::new();
    let mut lines = Map::new();
    let mut items: Vec<Map<String, Value>> = Vec::new();
    let mut item_lines: Vec<Map<String, Value>> = Vec::new();
    let mut items_open = false;
    let mut active = false;
    let mut pending = None;
    let mut pending_entries = 0;

    for (i, row) in rows.enumerate() {
        let number = i + 1;
        let error = |what| BacklogFormatError::new(number, what);
        let stripped = row.trim_start_matches(' ');
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        let indent = row.len() - stripped.len();
        if pending.is_some() && indent == 6 {
            if let Some(body) = stripped.strip_prefix("- ") {
                if body.is_empty() || body.starts_with(' ') {
                    return Err(error(DASH_SPACE));
                }
                let item = items
                    .last_mut()
                    .expect("pending dependency belongs to an item");
                item.get_mut("depends_on")
                    .and_then(Value::as_array_mut)
                    .expect("pending list")
                    .push(parse_scalar(body, number)?.into());
                pending_entries += 1;
                continue;
            }
        }
        close_pending(&mut pending, pending_entries)?;

        if indent == 0 {
            if row.starts_with("---") || row.starts_with("...") {
                return Err(error("document markers are not allowed"));
            }
            if row.starts_with('%') {
                return Err(error("directives are not allowed"));
            }
            let (key, value) = split_key(row, number)?;
            if !matches!(key, "version" | "items") {
                return Err(BacklogFormatError::new(
                    number,
                    format!("unknown top-level key `{key}` (only `version` and `items`)"),
                ));
            }
            if lines.contains_key(key) {
                return Err(BacklogFormatError::new(
                    number,
                    format!("`{key}` is repeated"),
                ));
            }
            if items_open && items.is_empty() {
                return Err(BacklogFormatError::new(
                    line_number(&lines["items"]),
                    EMPTY_ITEMS,
                ));
            }
            lines.insert(key.into(), number.into());
            active = false;
            items_open = false;
            match (key, value) {
                ("version", Some(value)) => {
                    data.insert(key.into(), parse_int(value, number)?.into());
                }
                ("version", None) => return Err(error("`version` needs the value 1")),
                (_, None) => items_open = true,
                (_, Some(value)) => {
                    if !parse_flow_list(value, number)?.is_empty() {
                        return Err(error("`items:` takes a block list or `[]`"));
                    }
                }
            }
            continue;
        }

        let body = match indent {
            2 => {
                let body = stripped
                    .strip_prefix("- ")
                    .ok_or_else(|| error("wrong indentation (an item starts with `  - `)"))?;
                if !items_open {
                    return Err(error("an item outside `items:`"));
                }
                if body.is_empty() || body.starts_with(' ') {
                    return Err(error(DASH_SPACE));
                }
                items.push(Map::new());
                item_lines.push(Map::from_iter([("_item".into(), number.into())]));
                active = true;
                body
            }
            4 if active => {
                if stripped.starts_with("- ") {
                    return Err(error(
                        "wrong indentation (a list entry is at six spaces, under `depends_on:`)",
                    ));
                }
                stripped
            }
            6 if stripped.starts_with("- ") => {
                return Err(error("a list entry outside a `depends_on:` block"))
            }
            _ => return Err(error("wrong indentation")),
        };

        let (key, value) = split_key(body, number)?;
        if !matches!(
            key,
            "id" | "title" | "status" | "order" | "depends_on" | "size" | "detail" | "release"
        ) {
            return Err(BacklogFormatError::new(
                number,
                format!("unknown item key `{key}`"),
            ));
        }
        let il = item_lines.last_mut().expect("active item has line numbers");
        if il.contains_key(key) {
            return Err(BacklogFormatError::new(
                number,
                format!("`{key}` is repeated in this item"),
            ));
        }
        il.insert(key.into(), number.into());
        let value = match (key, value) {
            ("depends_on", None) => {
                pending = Some(number);
                pending_entries = 0;
                json!([])
            }
            ("depends_on", Some(value)) => json!(parse_flow_list(value, number)?),
            (_, None) => return Err(error(EMPTY_VALUE)),
            ("order" | "size", Some(value)) => parse_int(value, number)?.into(),
            (_, Some(value)) => parse_scalar(value, number)?.into(),
        };
        items
            .last_mut()
            .expect("active item")
            .insert(key.into(), value);
    }

    close_pending(&mut pending, pending_entries)?;
    for key in ["version", "items"] {
        if !lines.contains_key(key) {
            return Err(BacklogFormatError::new(
                count.max(1),
                format!("the top-level key `{key}` is missing"),
            ));
        }
    }
    if items_open && items.is_empty() {
        return Err(BacklogFormatError::new(
            line_number(&lines["items"]),
            EMPTY_ITEMS,
        ));
    }
    // Python pre-inserts the list keys before reading any top-level entries.
    data.shift_insert(0, "items".into(), json!(items));
    lines.shift_insert(0, "item".into(), json!(item_lines));
    Ok((Value::Object(data), Value::Object(lines)))
}

pub(super) fn line_number(value: &Value) -> usize {
    value.as_u64().unwrap_or(1) as usize
}
