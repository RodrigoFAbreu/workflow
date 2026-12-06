//! What the default `warnings.showwarning` of CPython 3.14 prints for a `SyntaxWarning` that
//! `ast.parse` emits (port step 5g, `_static_import_closure`): the line
//! `warnings.formatwarning` builds, then the source line `linecache.getline` reads from the file
//! **on disk** (not from the parsed text), stripped, after two spaces.
//!
//! [`Linecache`] is `linecache.getlines` for the files a Workflow process reads: a cache keyed by
//! the file name for the life of the process (the first successful read wins, a failed read is
//! not cached), the name resolved against an explicit working directory (Python's `os.stat` is
//! relative to the process's), and the file read as `tokenize.open` reads it: the UTF-8 BOM and
//! the PEP 263 cookie of the first two lines (`detect_encoding`), strict decoding, universal
//! newlines, `readlines()`.
//!
//! The domain (`DIV-LINECACHE-ENV` in `rust/parity/defects.toml`): a relative name absent from
//! the working directory reads no line (Python then searches `sys.path`, whose first entry in
//! production is the installed `scripts/` directory, so for the closure's repository-relative
//! `scripts/x.py` a hit needs a `scripts/scripts/x.py` there); no archive importer is
//! consulted; a cookie outside the `utf-8` and `latin-1` families is an unknown encoding (no
//! line; Python decodes with the codec when its registry knows the name); and a path that is
//! neither a regular file nor a directory (a FIFO, a device) is not opened (no line; Python
//! would open it, and block on a FIFO). `PYTHONWARNINGS` and `-W` are not read: every warning
//! prints, as under Python's default filters.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use workflow_pyast::errors::Warning;

use crate::pyfmt::py_strip;

/// `linecache.cache` for one process.
#[derive(Debug, Default)]
pub struct Linecache {
    cache: Mutex<HashMap<String, Vec<String>>>,
}

impl Linecache {
    /// An empty cache (tests; a process uses [`Linecache::global`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// The process's cache.
    pub fn global() -> &'static Linecache {
        static GLOBAL: OnceLock<Linecache> = OnceLock::new();
        GLOBAL.get_or_init(Linecache::new)
    }

    /// `linecache.getlines(filename)`, `filename` resolved against `cwd`.
    pub fn getlines(&self, cwd: &Path, filename: &str) -> Vec<String> {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(lines) = cache.get(filename) {
            return lines.clone();
        }
        match read_lines(cwd, filename) {
            Some(lines) => {
                cache.insert(filename.to_owned(), lines.clone());
                lines
            }
            None => Vec::new(),
        }
    }

    /// `linecache.getline(filename, lineno)`: the line with its `\n`, or `""`.
    pub fn getline(&self, cwd: &Path, filename: &str, lineno: i64) -> String {
        let lines = self.getlines(cwd, filename);
        match usize::try_from(lineno) {
            Ok(n) if n >= 1 && n <= lines.len() => lines[n - 1].clone(),
            _ => String::new(),
        }
    }
}

/// `updatecache(filename)` without its `sys.path`, lazy-loader and archive branches.
fn read_lines(cwd: &Path, filename: &str) -> Option<Vec<String>> {
    if filename.is_empty() || (filename.starts_with('<') && filename.ends_with('>')) {
        // `_source_unavailable`, and a `<frozen ...>` name without `module_globals`
        return None;
    }
    if filename.starts_with("<frozen ") || filename.contains('\0') {
        return None;
    }
    let path = Path::new(filename);
    let full: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    // `os.stat` follows symbolic links; a failure on a relative name would search `sys.path`
    // (out of the domain: no line).
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() {
        // a directory fails to open (`IsADirectoryError`); a FIFO or a device is not opened
        return None;
    }
    let bytes = std::fs::read(&full).ok()?;
    let text = decode_source(&bytes)?;
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        current.push(c);
        if c == '\n' {
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push("\n".to_owned());
    } else if let Some(last) = lines.last_mut() {
        if !last.ends_with('\n') {
            last.push('\n');
        }
    }
    Some(lines)
}

/// The two encodings of the domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Latin1,
}

/// `tokenize.open(path).read()`: `detect_encoding` over the first two lines (split on `\n`),
/// then the whole file decoded strictly, with universal newlines. `None` is any `SyntaxError`,
/// `UnicodeDecodeError` or unknown encoding `linecache` swallows.
fn decode_source(bytes: &[u8]) -> Option<String> {
    let (bom, body) = match bytes.strip_prefix(b"\xef\xbb\xbf") {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    let mut rest = body;
    let mut read_line = || -> &[u8] {
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .map_or(rest.len(), |i| i + 1);
        let (line, tail) = rest.split_at(end);
        rest = tail;
        line
    };
    let first = read_line();
    let encoding = if first.is_empty() {
        Encoding::Utf8
    } else if let Some(enc) = find_cookie(first, bom)? {
        check(first, enc)?;
        enc
    } else if !blank(first) {
        check(first, Encoding::Utf8)?;
        Encoding::Utf8
    } else {
        let second = read_line();
        let both = [first, second].concat();
        if second.is_empty() {
            check(first, Encoding::Utf8)?;
            Encoding::Utf8
        } else if let Some(enc) = find_cookie(second, bom)? {
            check(&both, enc)?;
            enc
        } else {
            check(&both, Encoding::Utf8)?;
            Encoding::Utf8
        }
    };
    let text = decode(body, encoding)?;
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn decode(bytes: &[u8], encoding: Encoding) -> Option<String> {
    match encoding {
        Encoding::Utf8 => std::str::from_utf8(bytes).ok().map(str::to_owned),
        Encoding::Latin1 => Some(bytes.iter().map(|&b| char::from(b)).collect()),
    }
}

/// `detect_encoding`'s `check`: no NUL, and the line(s) decode.
fn check(line: &[u8], encoding: Encoding) -> Option<()> {
    if line.contains(&0) {
        return None;
    }
    decode(line, encoding).map(|_| ())
}

/// `blank_re.match(line)`: `^[ \t\f]*(?:[#\r\n]|$)`.
fn blank(line: &[u8]) -> bool {
    let rest = line.trim_ascii_start_matches();
    matches!(rest.first(), None | Some(b'#' | b'\r' | b'\n'))
}

trait TrimBlank {
    fn trim_ascii_start_matches(&self) -> &[u8];
}

impl TrimBlank for [u8] {
    fn trim_ascii_start_matches(&self) -> &[u8] {
        let n = self
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\x0c'))
            .count();
        &self[n..]
    }
}

/// `find_cookie(line)`: `Ok(None)` without a cookie, `Ok(Some(enc))` with one of the domain,
/// `None` (a `SyntaxError`) for an unknown encoding or a BOM with a non-UTF-8 cookie.
fn find_cookie(line: &[u8], bom: bool) -> Option<Option<Encoding>> {
    let Some(name) = cookie_name(line) else {
        return Some(None);
    };
    let enc = normal_name(name)?;
    if bom && enc != Encoding::Utf8 {
        return None;
    }
    Some(Some(enc))
}

/// `cookie_re.match(line).group(1)`: `^[ \t\f]*#.*?coding[:=][ \t]*([-\w.]+)` (ASCII, bytes;
/// `.` is any byte but `\n`); the lazy `.*?` takes the first `coding[:=]` followed by a name.
fn cookie_name(line: &[u8]) -> Option<&[u8]> {
    let rest = line.trim_ascii_start_matches();
    let rest = rest.strip_prefix(b"#")?;
    let limit = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let rest = &rest[..limit];
    let name_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
    for i in 0..rest.len() {
        let Some(after) = rest[i..].strip_prefix(b"coding") else {
            continue;
        };
        let Some(after) = after
            .strip_prefix(b":")
            .or_else(|| after.strip_prefix(b"="))
        else {
            continue;
        };
        let n = after
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count();
        let after = &after[n..];
        let len = after.iter().take_while(|&&b| name_byte(b)).count();
        if len > 0 {
            return Some(&after[..len]);
        }
    }
    None
}

/// `_get_normal_name` restricted to the domain: the `utf-8` and the `latin-1` families; any
/// other name is an unknown encoding here.
fn normal_name(name: &[u8]) -> Option<Encoding> {
    let head: String = name
        .iter()
        .take(12)
        .map(|&b| char::from(b.to_ascii_lowercase()))
        .map(|c| if c == '_' { '-' } else { c })
        .collect();
    if head == "utf-8" || head.starts_with("utf-8-") {
        return Some(Encoding::Utf8);
    }
    let latin = ["latin-1", "iso-8859-1", "iso-latin-1"];
    if latin.contains(&head.as_str()) || latin.iter().any(|l| head.starts_with(&format!("{l}-"))) {
        return Some(Encoding::Latin1);
    }
    None
}

/// What `showwarning` writes for one warning: `formatwarning`'s line, then, when the line
/// `linecache.getline` answers is not empty, two spaces, the line stripped (`str.strip()`) and a
/// newline (a blank line `"\n"` is not empty, so it prints as two spaces).
pub fn format_warning(cache: &Linecache, cwd: &Path, warning: &Warning, filename: &str) -> String {
    let mut text = warning.format(filename);
    let line = cache.getline(cwd, filename, warning.lineno);
    if !line.is_empty() {
        text.push_str("  ");
        text.push_str(py_strip(&line));
        text.push('\n');
    }
    text
}

/// The `warnings.showwarning` seam of the parse in `_static_import_closure`.
pub trait ShowWarning {
    /// Show one warning that `ast.parse(source, filename=filename)` emitted.
    fn show(&self, warning: &Warning, filename: &str);
}

/// The default `showwarning`: [`format_warning`] with the process's [`Linecache`], resolved
/// against `cwd`, written to stderr (a write error is ignored, as Python's is).
#[derive(Debug, Clone)]
pub struct StderrWarnings {
    /// The working directory `linecache` resolves a relative name against.
    pub cwd: PathBuf,
}

impl StderrWarnings {
    /// The seam for the process's working directory.
    pub fn for_process() -> Self {
        StderrWarnings {
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }
}

impl ShowWarning for StderrWarnings {
    fn show(&self, warning: &Warning, filename: &str) {
        let text = format_warning(Linecache::global(), &self.cwd, warning, filename);
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(text.as_bytes());
        let _ = err.flush();
    }
}

/// A seam that keeps what it would print (unit tests).
#[derive(Debug, Default)]
pub struct RecordedWarnings {
    /// The working directory `linecache` resolves against.
    pub cwd: PathBuf,
    /// The cache.
    pub cache: Linecache,
    /// The text printed so far.
    pub printed: Mutex<String>,
}

impl ShowWarning for RecordedWarnings {
    fn show(&self, warning: &Warning, filename: &str) {
        let text = format_warning(&self.cache, &self.cwd, warning, filename);
        self.printed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_str(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use workflow_pyast::errors::WarningCategory;

    fn write(dir: &Path, rel: &str, data: &[u8]) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn line(dir: &Path, rel: &str, lineno: i64) -> String {
        Linecache::new().getline(dir, rel, lineno)
    }

    /// `DIV-LINECACHE-ENV` (a): Python's `sys.path[0]` is the installed `scripts/`, so a
    /// repository-relative `scripts/x.py` would be found there only as `scripts/scripts/x.py`;
    /// the port never searches beyond the working directory.
    #[test]
    fn a_name_absent_from_the_working_directory_reads_no_line() {
        let dir = TestDir::new("linecache-syspath");
        write(&dir, "scripts/scripts/x.py", b"found via sys.path\n");
        assert_eq!(
            line(&dir.join("scripts"), "scripts/x.py", 1),
            "found via sys.path\n"
        );
        assert_eq!(line(&dir, "scripts/x.py", 1), "");
        assert_eq!(
            line(&dir, "scripts/scripts/x.py", 1),
            "found via sys.path\n"
        );
    }

    /// `DIV-LINECACHE-ENV` (c): only the `utf-8` and `latin-1` families of `_get_normal_name`
    /// decode; any other cookie, one Python's codec registry knows included, reads no line.
    #[test]
    fn a_cookie_outside_the_two_families_reads_no_line() {
        let dir = TestDir::new("linecache-cookie");
        for (i, cookie) in ["cp1252", "utf8", "ascii", "latin1", "UTF-16", "bogus"]
            .iter()
            .enumerate()
        {
            let name = format!("f{i}.py");
            write(
                &dir,
                &name,
                format!("# coding: {cookie}\nsecond\n").as_bytes(),
            );
            assert_eq!(line(&dir, &name, 2), "", "{cookie}");
        }
        let cases: [(&[u8], &str); 6] = [
            (b"# coding: latin-1\nx \xe9\n", "x \u{e9}\n"),
            (b"# coding=ISO_8859_1-x\nx \xe9\n", "x \u{e9}\n"),
            (
                b"#!/bin/sh\n# vim: fileencoding=iso-latin-1-z\nx \xe9\n",
                "x \u{e9}\n",
            ),
            (b"# coding: UTF-8-unix\nx \xc3\xa9\n", "x \u{e9}\n"),
            (b"x = 1\n# coding: latin-1\n\xc3\xa9\n", "\u{e9}\n"),
            (b"# coding coding: latin-1\n\xe9\n", "\u{e9}\n"),
        ];
        for (i, (data, want)) in cases.iter().enumerate() {
            let name = format!("g{i}.py");
            write(&dir, &name, data);
            let lineno = if data.starts_with(b"#!") { 3 } else { 2 };
            let lineno = if data.starts_with(b"x = 1") {
                3
            } else {
                lineno
            };
            assert_eq!(line(&dir, &name, lineno), *want, "{i}");
        }
        write(&dir, "bom.py", b"\xef\xbb\xbf# coding: latin-1\nx\n");
        assert_eq!(line(&dir, "bom.py", 2), "");
        write(&dir, "bomutf.py", b"\xef\xbb\xbf# coding: utf-8\nx\n");
        assert_eq!(line(&dir, "bomutf.py", 1), "# coding: utf-8\n");
    }

    #[test]
    fn the_cache_lives_as_long_as_the_process_and_a_failure_is_not_cached() {
        let dir = TestDir::new("linecache-cache");
        let cache = Linecache::new();
        assert_eq!(cache.getline(&dir, "a.py", 1), "");
        write(&dir, "a.py", b"one\n");
        assert_eq!(cache.getline(&dir, "a.py", 1), "one\n");
        write(&dir, "a.py", b"two\n");
        assert_eq!(cache.getline(&dir, "a.py", 1), "one\n");
        std::fs::remove_file(dir.join("a.py")).unwrap();
        assert_eq!(cache.getline(&dir, "a.py", 1), "one\n");
        // the key is the name: another working directory does not change the answer
        let other = TestDir::new("linecache-cache-other");
        assert_eq!(cache.getline(&other, "a.py", 1), "one\n");
        write(&dir, "bad.py", b"\xff\n");
        assert_eq!(cache.getline(&dir, "bad.py", 1), "");
        write(&dir, "bad.py", b"fixed\n");
        assert_eq!(cache.getline(&dir, "bad.py", 1), "fixed\n");
    }

    /// `DIV-LINECACHE-ENV` (e): a FIFO is stat-ed, never opened, so the lookup cannot block.
    #[test]
    fn a_fifo_is_not_opened() {
        let dir = TestDir::new("linecache-fifo");
        let fifo = dir.join("pipe.py");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|s| s.success()) {
            return; // no mkfifo on this system: nothing to show
        }
        let cwd = dir.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Linecache::new().getline(&cwd, "pipe.py", 1));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(10));
        if got.is_err() {
            // unblock the reader before failing, so the test process can exit
            let _ = std::fs::write(&fifo, b"x\n");
        }
        assert_eq!(got.as_deref(), Ok(""));
    }

    #[test]
    fn names_python_never_reads() {
        let dir = TestDir::new("linecache-names");
        write(&dir, "<string>", b"x\n");
        write(&dir, "<frozen x", b"x\n");
        assert_eq!(line(&dir, "<string>", 1), "");
        assert_eq!(line(&dir, "<frozen x", 1), "");
        assert_eq!(line(&dir, "", 1), "");
        assert_eq!(line(&dir, "a\0b", 1), "");
        std::fs::create_dir(dir.join("d.py")).unwrap();
        assert_eq!(line(&dir, "d.py", 1), "");
        let abs = dir.join("abs.py");
        write(&dir, "abs.py", b"absolute\n");
        let other = TestDir::new("linecache-names-other");
        assert_eq!(line(&other, abs.to_str().unwrap(), 1), "absolute\n");
        assert_eq!(line(&other, "/no/such/file.py", 1), "");
    }

    #[test]
    fn lines_are_read_as_tokenize_open_reads_them() {
        let dir = TestDir::new("linecache-lines");
        write(&dir, "e.py", b"");
        assert_eq!(line(&dir, "e.py", 1), "\n");
        assert_eq!(line(&dir, "e.py", 2), "");
        write(&dir, "n.py", b"a\r\nb\rc");
        let cache = Linecache::new();
        let got: Vec<String> = (0..=4).map(|n| cache.getline(&dir, "n.py", n)).collect();
        assert_eq!(got, ["", "a\n", "b\n", "c\n", ""]);
        write(&dir, "u.py", "a\u{2028}b\n\u{0c}c\n".as_bytes());
        assert_eq!(line(&dir, "u.py", 1), "a\u{2028}b\n");
        write(&dir, "z.py", b"a\x00\n");
        assert_eq!(line(&dir, "z.py", 1), "");
        write(&dir, "z3.py", b"a\nb\nc\x00\n");
        assert_eq!(line(&dir, "z3.py", 3), "c\0\n");
        write(&dir, "z2.py", b"\nb\x00\n");
        assert_eq!(line(&dir, "z2.py", 1), "");
        write(&dir, "x.py", b"ok\n\xff\n");
        assert_eq!(line(&dir, "x.py", 1), "");
    }

    #[test]
    fn the_warning_text_strips_the_line_and_keeps_a_blank_one() {
        let dir = TestDir::new("linecache-format");
        write(&dir, "w.py", "\x1c\u{a0} core \u{3000}\n\nlast".as_bytes());
        let cache = Linecache::new();
        let w = |lineno| Warning {
            category: WarningCategory::SyntaxWarning,
            message: "invalid escape sequence '\\d'".into(),
            lineno,
        };
        assert_eq!(
            format_warning(&cache, &dir, &w(1), "w.py"),
            "w.py:1: SyntaxWarning: invalid escape sequence '\\d'\n  core\n"
        );
        assert_eq!(
            format_warning(&cache, &dir, &w(2), "w.py"),
            "w.py:2: SyntaxWarning: invalid escape sequence '\\d'\n  \n"
        );
        assert_eq!(
            format_warning(&cache, &dir, &w(3), "w.py"),
            "w.py:3: SyntaxWarning: invalid escape sequence '\\d'\n  last\n"
        );
        assert_eq!(
            format_warning(&cache, &dir, &w(9), "w.py"),
            "w.py:9: SyntaxWarning: invalid escape sequence '\\d'\n"
        );
    }
}
