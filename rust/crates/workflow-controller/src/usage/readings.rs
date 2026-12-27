//! Reads Claude streams and Codex session files.

use std::{
    cmp::Ordering,
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use workflow_core::pyfmt::{
    conv::refuse_nul_path,
    datetime, decode_utf16_surrogatepass, decode_utf32_surrogatepass,
    os::{oserror, path_text, py_join, py_normalize, read_bytes},
};

use super::*;
use crate::{
    pynum::{self, Num},
    value::{self, LoadsBytesError, LoadsError},
    worker_stream::replace_lone_surrogates,
};

/// Settings for evaluating one provider.
#[derive(Clone, Debug)]
pub(crate) struct Limits {
    pub(crate) provider: Value,
    pub(crate) enabled: bool,
    pub(crate) pause_at_percent: Value,
    pub(crate) weekly_pause_at_percent: Value,
    pub(crate) resume_grace_seconds: Value,
    pub(crate) max_wait_seconds: Value,
    pub(crate) reservation_seconds: Value,
    pub(crate) default_job_percent: Value,
    pub(crate) default_job_weekly_percent: Value,
    pub(crate) run_cap_percent: Value,
    pub(crate) repository_cap_percent: Value,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            provider: text(PROVIDER_CLAUDE),
            enabled: true,
            pause_at_percent: Value::int(85),
            weekly_pause_at_percent: Value::int(95),
            resume_grace_seconds: Value::int(180),
            max_wait_seconds: Value::int(21600),
            reservation_seconds: Value::int(7200),
            default_job_percent: Value::int(8),
            default_job_weekly_percent: Value::int(1),
            run_cap_percent: Value::None,
            repository_cap_percent: Value::None,
        }
    }
}

/// Reads provider settings, with shared lease settings and an optional cap override.
pub(crate) fn limits_from_values(
    values: &Value,
    provider: &Value,
    run_cap: &Value,
) -> Result<Limits> {
    require_get(values)?;
    let prefix = if provider == &text(PROVIDER_CLAUDE) {
        "usage."
    } else {
        "usage.codex_"
    };
    let pick = |name, default, shared| {
        let prefix = if shared { "usage." } else { prefix };
        match field(values, &format!("{prefix}{name}")) {
            Value::None => default,
            value => value.clone(),
        }
    };
    let defaults = Limits::default();
    let cap = pick("run_cap_percent", defaults.run_cap_percent, false);
    Ok(Limits {
        provider: provider.clone(),
        enabled: pick("enabled", Value::Bool(defaults.enabled), true).truthy(),
        pause_at_percent: pick("pause_at_percent", defaults.pause_at_percent, false),
        weekly_pause_at_percent: pick(
            "weekly_pause_at_percent",
            defaults.weekly_pause_at_percent,
            false,
        ),
        resume_grace_seconds: pick("resume_grace_seconds", defaults.resume_grace_seconds, true),
        max_wait_seconds: pick("max_wait_seconds", defaults.max_wait_seconds, true),
        reservation_seconds: pick("reservation_seconds", defaults.reservation_seconds, true),
        default_job_percent: pick("default_job_percent", defaults.default_job_percent, false),
        default_job_weekly_percent: pick(
            "default_job_weekly_percent",
            defaults.default_job_weekly_percent,
            false,
        ),
        run_cap_percent: if matches!(run_cap, Value::None) {
            cap
        } else {
            run_cap.clone()
        },
        repository_cap_percent: pick(
            "repository_cap_percent",
            defaults.repository_cap_percent,
            false,
        ),
    })
}

/// Builds a reading in the order used by the shared record.
pub(crate) fn make_reading(
    provider: &Value,
    window: &Value,
    percent: &Value,
    resets_at: &Value,
    observed_at: &Value,
    source: &Value,
) -> Result<Value> {
    let percent = match percent {
        Value::Str(raw) => pynum::float_from_str(raw),
        _ => Num::from_value(percent)
            .ok_or_else(|| {
                type_error(format!(
                    "float() argument must be a string or a real number, not '{}'",
                    percent.type_name()
                ))
            })
            .and_then(|n| n.to_f64()),
    }?;
    Ok(obj([
        ("provider", provider.clone()),
        ("window", window.clone()),
        ("percent", Value::Float(percent)),
        ("resets_at", resets_at.clone()),
        ("observed_at", observed_at.clone()),
        ("source", source.clone()),
    ]))
}

/// Tests whether the value is a bounded real number, excluding booleans.
pub(crate) fn is_number(value: &Value) -> bool {
    match value {
        Value::Int(n) => n
            .parse::<i64>()
            .is_ok_and(|n| n.unsigned_abs() <= NUMBER_LIMIT as u64),
        Value::Float(n) => n.abs() <= NUMBER_LIMIT as f64,
        _ => false,
    }
}

/// Tests whether the value is a bounded nonnegative percentage.
pub(crate) fn is_percent(value: &Value) -> bool {
    match value {
        Value::Int(n) => n
            .parse::<i64>()
            .is_ok_and(|n| (0..=PERCENT_LIMIT as i64).contains(&n)),
        Value::Float(n) => (0.0..=PERCENT_LIMIT).contains(n),
        _ => false,
    }
}

/// Tests whether two reset times are within the jitter of one window.
pub(crate) fn same_window(a: &Value, b: &Value) -> Result<bool> {
    let (Some(left), Some(right)) = (Num::from_value(a), Num::from_value(b)) else {
        return Err(type_error(format!(
            "unsupported operand type(s) for -: '{}' and '{}'",
            a.type_name(),
            b.type_name()
        )));
    };
    let limit = Num::from(WINDOW_JITTER_SECONDS);
    let negative_limit = Num::from(-WINDOW_JITTER_SECONDS);
    if matches!((&left, &right), (Num::Int(_), Num::Int(_))) {
        let delta = left.add(&right.mul(&Num::from(-1))?)?;
        Ok(delta.compare(&limit) != Some(Ordering::Greater)
            && delta.compare(&negative_limit) != Some(Ordering::Less))
    } else {
        Ok((left.to_f64()? - right.to_f64()?).abs() <= WINDOW_JITTER_SECONDS as f64)
    }
}

/// Returns a valid observation time as a float.
pub(crate) fn observed_stamp(reading: &Value) -> Result<Option<f64>> {
    require_get(reading)?;
    let value = field(reading, "observed_at");
    if !is_number(value) {
        return Ok(None);
    }
    Num::from_value(value).map(|n| n.to_f64()).transpose()
}

/// Treats a missing observation time as older than any valid one.
pub(crate) fn observed(reading: &Value) -> Result<f64> {
    Ok(observed_stamp(reading)?.unwrap_or(f64::NEG_INFINITY))
}

pub(crate) fn compare(a: &Value, b: &Value, op: &str) -> Result<Option<Ordering>> {
    match (a, b) {
        (Value::Str(a), Value::Str(b)) => Ok(Some(a.cmp(b))),
        (Value::List(a), Value::List(b)) => {
            for (left, right) in a.iter().zip(b) {
                // Every NaN of a document is one object, which equals itself in a list.
                let nan = |value: &Value| matches!(value, Value::Float(n) if n.is_nan());
                if left != right && !(nan(left) && nan(right)) {
                    return compare(left, right, op);
                }
            }
            Ok(Some(a.len().cmp(&b.len())))
        }
        _ => match (Num::from_value(a), Num::from_value(b)) {
            (Some(a), Some(b)) => Ok(a.compare(&b)),
            _ => Err(type_error(format!(
                "'{op}' not supported between instances of '{}' and '{}'",
                a.type_name(),
                b.type_name()
            ))),
        },
    }
}

/// Merges readings by reset time, then usage and observation time within a window.
pub(crate) fn merge_reading(stored: &Value, incoming: &Value) -> Result<Value> {
    let Value::Dict(incoming_entries) = incoming else {
        return Err(type_error("incoming reading must be a dict"));
    };
    if matches!(stored, Value::None) {
        return Ok(incoming.clone());
    }
    let Value::Dict(stored_entries) = stored else {
        return Err(type_error("stored reading must be a dict"));
    };
    let old_reset = index(stored, "resets_at")?;
    let new_reset = index(incoming, "resets_at")?;
    if !same_window(old_reset, new_reset)? {
        return Ok(
            if compare(new_reset, old_reset, ">")? == Some(Ordering::Greater) {
                incoming
            } else {
                stored
            }
            .clone(),
        );
    }
    let new_percent = index(incoming, "percent")?;
    let old_percent = index(stored, "percent")?;
    let new_wins = compare(new_percent, old_percent, ">")? == Some(Ordering::Greater)
        || (new_percent == old_percent && observed(incoming)? > observed(stored)?);
    let mut winner = if new_wins {
        incoming_entries
    } else {
        stored_entries
    }
    .clone();
    let reset = if compare(new_reset, old_reset, ">")? == Some(Ordering::Greater) {
        new_reset
    } else {
        old_reset
    };
    set(&mut winner, "resets_at", reset.clone());
    Ok(Value::Dict(winner))
}

fn replace_pair(pairs: &mut Vec<(Value, Value)>, key: Value, value: Value) {
    if let Some((_, current)) = pairs.iter_mut().find(|(existing, _)| existing == &key) {
        *current = value;
    } else {
        pairs.push((key, value));
    }
}

/// Returns the current percentage, or null when there is no reading.
pub(crate) fn window_percent(reading: &Value, now: &Value) -> Result<Value> {
    if matches!(reading, Value::None) {
        return Ok(Value::None);
    }
    let reset = index(reading, "resets_at")?;
    if matches!(
        compare(reset, now, "<=")?,
        Some(Ordering::Less | Ordering::Equal)
    ) {
        return Ok(Value::Float(0.0));
    }
    index(reading, "percent").cloned()
}

pub(crate) fn ensure_hashable(value: &Value) -> Result<()> {
    if matches!(value, Value::List(_) | Value::Dict(_)) {
        let kind = value.type_name();
        return Err(type_error(format!(
            "cannot use '{kind}' as a dict key (unhashable type: '{kind}')"
        )));
    }
    Ok(())
}

/// Indexes readings by window. Later readings replace earlier values in place.
pub(crate) fn by_window(readings: &Value) -> Result<Vec<(Value, Value)>> {
    match readings {
        Value::None => Ok(Vec::new()),
        Value::Dict(items) => Ok(items
            .iter()
            .filter(|(_, value)| !matches!(value, Value::None))
            .map(|(key, value)| (text(key), value.clone()))
            .collect()),
        Value::List(items) => {
            let mut out = Vec::new();
            for reading in items {
                let key = index(reading, "window")?;
                ensure_hashable(key)?;
                replace_pair(&mut out, key.clone(), reading.clone());
            }
            Ok(out)
        }
        Value::Str(raw) if raw.is_empty() => Ok(Vec::new()),
        Value::Str(_) => Err(type_error("string indices must be integers, not 'str'")),
        _ => Err(type_error(format!(
            "'{}' object is not iterable",
            readings.type_name()
        ))),
    }
}

/// Converts utilization to a rounded percentage, preserving the number type.
pub(crate) fn claude_percent(utilization: &Value) -> Option<Value> {
    if !is_number(utilization) {
        return None;
    }
    let percent = match utilization {
        Value::Int(n) => Value::int(100 * n.parse::<i64>().ok()?),
        Value::Float(n) => Value::Float(pynum::round_ndigits(100.0 * n, 6)),
        _ => return None,
    };
    is_percent(&percent).then_some(percent)
}

/// Reads the windows in a Claude rate limit event.
pub(crate) fn claude_event_readings(
    event: &Value,
    observed_at: &Value,
    source: &Value,
) -> Result<Value> {
    require_get(event)?;
    let info = field(event, "rate_limit_info");
    let mut out = Vec::new();
    for (key, window) in CLAUDE_WINDOW_KEYS {
        let entry = field(field(info, "unifiedWindows"), key);
        let reset = field(entry, "resetsAt");
        if let Some(percent) =
            claude_percent(field(entry, "utilization")).filter(|_| is_number(reset))
        {
            out.push((
                window.to_owned(),
                make_reading(
                    &text(PROVIDER_CLAUDE),
                    &text(window),
                    &percent,
                    reset,
                    observed_at,
                    source,
                )?,
            ));
        }
    }
    let name = field(info, "rateLimitType");
    ensure_hashable(name)?;
    if let Some((_, window)) = CLAUDE_WINDOW_KEYS
        .iter()
        .find(|(key, _)| name == &text(*key))
    {
        let fallback_reset = field(info, "resetsAt");
        let unified = out.iter().find(|(key, _)| key == window);
        if field(info, "status") == &text("rejected") {
            let reset = unified.map_or(fallback_reset, |(_, reading)| field(reading, "resets_at"));
            if is_number(reset) {
                let reading = make_reading(
                    &text(PROVIDER_CLAUDE),
                    &text(*window),
                    &Value::Float(100.0),
                    reset,
                    observed_at,
                    source,
                )?;
                set(&mut out, window, reading);
            }
        } else if let Some(percent) = claude_percent(field(info, "utilization"))
            .filter(|_| unified.is_none() && is_number(fallback_reset))
        {
            out.push((
                (*window).to_owned(),
                make_reading(
                    &text(PROVIDER_CLAUDE),
                    &text(*window),
                    &percent,
                    fallback_reset,
                    observed_at,
                    source,
                )?,
            ));
        }
    }
    Ok(Value::Dict(out))
}

/// How a caller supplies a Claude stream.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ClaudeSource<'a> {
    Bytes(&'a [u8]),
    Text(&'a str),
    Path(&'a Path),
}

fn mtime(metadata: &Metadata) -> f64 {
    metadata.mtime() as f64 + metadata.mtime_nsec() as f64 * 1e-9
}

/// Returns the stream bytes, their observation time, and the source label.
pub(crate) fn claude_source(
    source: ClaudeSource<'_>,
    observed_at: &Value,
) -> Result<(Vec<u8>, Value, String)> {
    let (data, stamp, label) = match source {
        ClaudeSource::Path(path) => {
            let path = py_normalize(path);
            let data = read_bytes(&path).map_err(|error| error.exception(&path))?;
            let stamp = if matches!(observed_at, Value::None) {
                refuse_nul_path(&path, Some("stat"))?;
                let meta = fs::metadata(&path).map_err(|e| oserror(&e, Some(&path), None))?;
                Value::Float(mtime(&meta))
            } else {
                observed_at.clone()
            };
            (data, stamp, path_text(&path))
        }
        ClaudeSource::Bytes(data) => (
            data.to_vec(),
            stream_stamp(observed_at),
            "claude-stream".into(),
        ),
        ClaudeSource::Text(data) => (
            data.as_bytes().to_vec(),
            stream_stamp(observed_at),
            "claude-stream".into(),
        ),
    };
    Ok((data, stamp, label))
}

fn stream_stamp(observed_at: &Value) -> Value {
    if matches!(observed_at, Value::None) {
        let seconds = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs_f64(),
            Err(error) => -error.duration().as_secs_f64(),
        };
        Value::Float(seconds)
    } else {
        observed_at.clone()
    }
}

fn json_lines(data: &[u8]) -> impl Iterator<Item = Value> + '_ {
    // Splitting CRLF into two delimiters only adds an empty line, which is invalid JSON.
    data.split(|byte| matches!(byte, b'\r' | b'\n'))
        .filter_map(load_line)
}

fn load_line(raw: &[u8]) -> Option<Value> {
    match read_line(raw) {
        Line::Json(value) | Line::Repaired(value) => Some(value),
        Line::TooDeep | Line::NotJson => None,
    }
}

/// What a line of JSON lines holds.
#[derive(Debug)]
pub(crate) enum Line {
    Json(Value),
    /// The same with every lone surrogate replaced by U+FFFD (D-006).
    Repaired(Value),
    /// More levels than this port reads (D-011).
    TooDeep,
    /// Python raises a `ValueError`.
    NotJson,
}

/// `json.loads(raw)`
pub(crate) fn read_line(raw: &[u8]) -> Line {
    match value::loads_bytes(raw) {
        Ok(value) => Line::Json(value),
        Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(message)))
            if message.contains("surrogate") =>
        {
            match decode_line_for_repair(raw) {
                Some(decoded) => repaired(&decoded),
                None => Line::NotJson,
            }
        }
        Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(_))) => Line::TooDeep,
        // ValueError includes decoding failures.
        Err(_) => Line::NotJson,
    }
}

fn repaired(text: &str) -> Line {
    match value::loads(&replace_lone_surrogates(text)) {
        Ok(value) => Line::Repaired(value),
        Err(LoadsError::OutOfDomain(_)) => Line::TooDeep,
        Err(_) => Line::NotJson,
    }
}

/// `json.loads(text)` of a line of text.
pub(crate) fn read_text_line(text: &str) -> Line {
    match value::loads(text) {
        Ok(value) => Line::Json(value),
        Err(LoadsError::OutOfDomain(_)) => repaired(text),
        Err(_) => Line::NotJson,
    }
}

// The shared reader detects the encoding but does not expose the decoded text.
// Decode only lines it has already checked and refused for a lone surrogate.
fn decode_line_for_repair(raw: &[u8]) -> Option<String> {
    let utf16 = |skip, be| {
        decode_utf16_surrogatepass(raw, skip, be)
            .ok()
            .map(|(s, _)| s)
    };
    let utf32 = |skip, be| {
        decode_utf32_surrogatepass(raw, skip, be)
            .ok()
            .map(|(s, _)| s)
    };
    match raw {
        [0xff, 0xfe, 0, 0, ..] => utf32(4, false),
        [0, 0, 0xfe, 0xff, ..] => utf32(4, true),
        [0xff, 0xfe, ..] => utf16(2, false),
        [0xfe, 0xff, ..] => utf16(2, true),
        [0, 0, _, _, ..] => utf32(0, true),
        [0, _, _, _, ..] | [0, _] => utf16(0, true),
        [_, 0, 0, 0, ..] => utf32(0, false),
        [_, 0, _, _, ..] | [_, 0] => utf16(0, false),
        _ => {
            let mut rest = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
            let mut text = String::new();
            loop {
                match std::str::from_utf8(rest) {
                    Ok(tail) => {
                        text.push_str(tail);
                        return Some(text);
                    }
                    Err(error) => {
                        let (valid, invalid) = rest.split_at(error.valid_up_to());
                        let [0xed, 0xa0..=0xbf, 0x80..=0xbf, tail @ ..] = invalid else {
                            return None;
                        };
                        text.push_str(std::str::from_utf8(valid).ok()?);
                        text.push('\u{fffd}');
                        rest = tail;
                    }
                }
            }
        }
    }
}

/// Returns the first and last reading for each window in encounter order.
pub(crate) fn read_claude_stream_span(
    source: ClaudeSource<'_>,
    observed_at: &Value,
) -> Result<(Value, Value)> {
    let (data, stamp, label) = claude_source(source, observed_at)?;
    let source = text(label);
    let mut first: Pairs = Vec::new();
    let mut last = Vec::new();
    for event in json_lines(&data) {
        if field(&event, "type") != &text("rate_limit_event") {
            continue;
        }
        if let Value::Dict(windows) = claude_event_readings(&event, &stamp, &source)? {
            for (window, reading) in windows {
                if !first.iter().any(|(key, _)| key == &window) {
                    first.push((window.clone(), reading.clone()));
                }
                set(&mut last, &window, reading);
            }
        }
    }
    Ok((Value::Dict(first), Value::Dict(last)))
}

pub(crate) fn ordered_windows(readings: &Value) -> Vec<Value> {
    WINDOWS
        .iter()
        .filter_map(|window| readings.get(window).cloned())
        .collect()
}

/// Returns the last Claude readings in window order.
pub(crate) fn read_claude_stream(
    source: ClaudeSource<'_>,
    observed_at: &Value,
) -> Result<Vec<Value>> {
    let (_, last) = read_claude_stream_span(source, observed_at)?;
    Ok(ordered_windows(&last))
}

/// Parses an ISO date or time into seconds since the Unix epoch.
pub(crate) fn parse_timestamp(value: &Value) -> Option<f64> {
    let Value::Str(raw) = value else { return None };
    let utc;
    let input = match raw.strip_suffix('Z') {
        Some(prefix) => {
            utc = format!("{prefix}+00:00");
            &utc
        }
        None => raw,
    };
    let micros = datetime::fromisoformat_utc(input)? - 719_162 * 86_400_000_000;
    // timedelta.total_seconds divides two integers with one rounding to float.
    Num::Int(micros.to_string()).div(1_000_000).ok()
}

/// Finds rate limits in the payload, then at the top level.
pub(crate) fn codex_rate_limits(event: &Value) -> Result<Option<&Value>> {
    require_get(event)?;
    Ok([field(event, "payload"), event]
        .into_iter()
        .filter_map(|holder| holder.get("rate_limits"))
        .find(|rates| matches!(rates, Value::Dict(_))))
}

pub(crate) fn rollout_paths(root: &Path, depth: usize, paths: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    // pathlib takes a snapshot of scandir() before visiting each child. Both APIs
    // preserve directory order here, including hidden names and symlink aliases.
    let Ok(entries) = entries.collect::<std::io::Result<Vec<_>>>() else {
        return;
    };
    for entry in entries {
        let path = entry.path();
        if depth != 0 {
            if entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && path.is_dir()))
            {
                rollout_paths(&path, depth - 1, paths);
            }
        } else {
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if name.starts_with(b"rollout-") && name.ends_with(b".jsonl") && path.is_file() {
                paths.push(path);
            }
        }
    }
}

fn latest_rollouts(
    root: &Path,
    stat: impl Fn(&Path) -> std::io::Result<Metadata>,
) -> Vec<(PathBuf, f64)> {
    let mut paths = Vec::new();
    rollout_paths(root, 3, &mut paths);
    let files = paths
        .into_iter()
        .map(|path| {
            let stamp = mtime(&stat(&path)?);
            Ok((path, stamp))
        })
        .collect::<std::io::Result<Vec<_>>>();
    // A stat failure aborts discovery, even if the file would fall outside the scan limit.
    let Ok(mut files) = files else {
        return Vec::new();
    };
    files.sort_by(|(_, a), (_, b)| b.total_cmp(a));
    files
}

pub(crate) fn read_tail(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(size.saturating_sub(CODEX_TAIL_BYTES)))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

fn codex_candidates(data: &[u8], source: &Value, candidates: &mut Vec<(f64, Value)>) -> Result<()> {
    for event in json_lines(data) {
        if !matches!(event, Value::Dict(_)) {
            continue;
        }
        let limits = codex_rate_limits(&event)?;
        let stamp = parse_timestamp(field(&event, "timestamp"));
        let (Some(limits), Some(stamp)) = (limits, stamp) else {
            continue;
        };
        for key in ["primary", "secondary"] {
            let entry = field(limits, key);
            let minutes = field(entry, "window_minutes");
            ensure_hashable(minutes)?;
            let window = CODEX_WINDOW_MINUTES
                .iter()
                .find(|(key, _)| minutes == &Value::int(*key));
            let (percent, reset) = (field(entry, "used_percent"), field(entry, "resets_at"));
            if let Some((_, window)) = window.filter(|_| is_percent(percent) && is_number(reset)) {
                candidates.push((
                    stamp,
                    make_reading(
                        &text(PROVIDER_CODEX),
                        &text(*window),
                        percent,
                        reset,
                        &Value::Float(stamp),
                        source,
                    )?,
                ));
            }
        }
    }
    Ok(())
}

fn merge_windows(merged: &mut Pairs, readings: impl IntoIterator<Item = Value>) -> Result<()> {
    for reading in readings {
        if let Some(Value::Str(window)) = reading.get("window") {
            let stored = merged
                .iter()
                .find(|(key, _)| key == window)
                .map_or(&Value::None, |(_, value)| value);
            let winner = merge_reading(stored, &reading)?;
            set(merged, window, winner);
        }
    }
    Ok(())
}

/// Reads the newest session files and merges their usage by window.
pub(crate) fn read_codex_home(codex_home: &Path, max_files: i64) -> Result<Vec<Value>> {
    read_codex_home_with(codex_home, max_files, |path| fs::metadata(path), read_tail)
}

pub(crate) fn read_codex_home_with(
    codex_home: &Path,
    max_files: i64,
    stat: impl Fn(&Path) -> std::io::Result<Metadata>,
    tail: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<Vec<Value>> {
    let root = py_join(codex_home, Path::new("sessions"));
    refuse_nul_path(&root, Some("scandir"))?;
    let files = latest_rollouts(&root, stat);
    let len = files.len();
    let count = if max_files >= 0 {
        usize::try_from(max_files).unwrap_or(usize::MAX)
    } else {
        len.saturating_sub(usize::try_from(max_files.unsigned_abs()).unwrap_or(usize::MAX))
    };
    let mut candidates = Vec::new();
    for (path, _) in files.into_iter().take(count) {
        if let Ok(data) = tail(&path) {
            codex_candidates(&data, &text(path_text(&path)), &mut candidates)?;
        }
    }
    candidates.sort_by(|(a, _), (b, _)| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut merged = Vec::new();
    merge_windows(
        &mut merged,
        candidates.into_iter().map(|(_, reading)| reading),
    )?;
    Ok(ordered_windows(&Value::Dict(merged)))
}

/// Merges readings from several explicitly supplied homes.
pub(crate) fn read_codex_homes<P: AsRef<Path>>(
    codex_homes: impl IntoIterator<Item = P>,
) -> Result<Vec<Value>> {
    let mut merged = Vec::new();
    for home in codex_homes {
        merge_windows(
            &mut merged,
            read_codex_home(home.as_ref(), CODEX_FILES_SCANNED)?,
        )?;
    }
    Ok(ordered_windows(&Value::Dict(merged)))
}
