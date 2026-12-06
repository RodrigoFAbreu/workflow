//! Helpers shared by the differential tests: finding the reference interpreter
//! and running `tools/oracle.py`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A skip, or a failure when CI is "true": a gated test must not pass silently there.
pub fn skip(reason: &str) {
    assert!(
        std::env::var("CI").as_deref() != Ok("true"),
        "CI is true but: {reason}"
    );
    eprintln!("SKIP: {reason}");
}

/// True when `python3` is exactly CPython 3.14.10 (the reference) with
/// Unicode 16.0.0.
pub fn reference_python() -> bool {
    Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, unicodedata; sys.exit(sys.implementation.name != 'cpython' \
             or sys.version_info[:3] != (3, 14, 10) or unicodedata.unidata_version != '16.0.0')",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The crate directory.
pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Run `python3 -I <script> <args>` and return its stdout; panics on failure.
pub fn run_python(script: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(args)
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{} failed: {}",
        script.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// One oracle record: a name, a source and the expected text.
pub struct Case {
    pub name: String,
    pub source: String,
    pub expected: String,
}

/// Parse the `#case` records `tools/oracle.py` writes.
pub fn parse_cases(data: &[u8]) -> Vec<Case> {
    let mut out = Vec::new();
    let mut i = 0;
    let line = |i: &mut usize| -> String {
        let start = *i;
        while data[*i] != b'\n' {
            *i += 1;
        }
        let s = String::from_utf8(data[start..*i].to_vec()).expect("utf-8 header");
        *i += 1;
        s
    };
    while i < data.len() {
        let head = line(&mut i);
        let name = head
            .strip_prefix("#case ")
            .expect("#case header")
            .to_owned();
        let sizes = line(&mut i);
        let (a, b) = sizes.split_once(' ').expect("two sizes");
        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
        let source = String::from_utf8(data[i..i + a].to_vec()).expect("utf-8 source");
        i += a;
        let expected = String::from_utf8(data[i..i + b].to_vec()).expect("utf-8 expected");
        i += b;
        out.push(Case {
            name,
            source,
            expected,
        });
    }
    out
}

/// Lowercase hex of bytes.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// True when the full corpus was asked for (`PYAST_FULL=1`).
pub fn full() -> bool {
    std::env::var("PYAST_FULL").as_deref() == Ok("1")
}

/// The filename every differential parse uses (it does not exist, so CPython
/// reads no error text from a file).
pub const FILENAME: &str = "/nonexistent/pyast-oracle/source.py";

/// Python's `hex(int(literal))` for an int literal (underscores removed).
fn int_hex(lit: &str) -> String {
    let lower = lit.to_ascii_lowercase();
    let (base, digits) = match lower.get(..2) {
        Some("0x") => (16, &lower[2..]),
        Some("0o") => (8, &lower[2..]),
        Some("0b") => (2, &lower[2..]),
        _ => (10, &lower[..]),
    };
    let mut limbs: Vec<u32> = vec![0]; // little-endian base 2^32
    for c in digits.chars() {
        let mut carry = u64::from(c.to_digit(base).expect("digit"));
        for limb in &mut limbs {
            let v = u64::from(*limb) * u64::from(base) + carry;
            *limb = v as u32;
            carry = v >> 32;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
    }
    while limbs.len() > 1 && limbs[limbs.len() - 1] == 0 {
        limbs.pop();
    }
    let mut out = format!("{:x}", limbs[limbs.len() - 1]);
    for limb in limbs.iter().rev().skip(1) {
        out += &format!("{limb:08x}");
    }
    format!("0x{out}")
}

/// Python's `float(literal).hex()`.
fn float_hex(lit: &str) -> String {
    let x: f64 = lit.parse().expect("float literal");
    if x.is_infinite() {
        return "inf".to_owned();
    }
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7FF) as i64;
    let mant = bits & ((1 << 52) - 1);
    if exp == 0 && mant == 0 {
        return "0x0.0p+0".to_owned();
    }
    let (lead, e) = if exp == 0 {
        (0, -1022)
    } else {
        (1, exp - 1023)
    };
    format!("0x{lead}.{mant:013x}p{e:+}")
}

fn enc_str(b: &[u8]) -> String {
    format!("s{}", hex(b))
}

fn enc_field(f: &workflow_pyast::ast::F, constant: bool) -> String {
    use workflow_pyast::ast::{Const, F};
    match f {
        F::Null => "~".to_owned(),
        F::Node(_) | F::Simple(_) => "N".to_owned(),
        F::Int(n) => format!("n{n}"),
        F::Ident(s) => enc_str(s.as_bytes()),
        F::Str(s) => enc_str(&s.to_utf8_surrogatepass()),
        F::Seq(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|x| enc_field(x, false))
                .collect::<Vec<_>>()
                .join(",")
        ),
        F::Const(c) => match c {
            Const::None => "~".to_owned(),
            Const::True => "T".to_owned(),
            Const::False => "F".to_owned(),
            Const::Ellipsis => "E".to_owned(),
            Const::Int(t) if constant => format!("i{}", int_hex(t)),
            Const::Float(t) if constant => format!("f{}", float_hex(t)),
            Const::Complex(t) if constant => format!("c{}", float_hex(&t[..t.len() - 1])),
            Const::Int(_) | Const::Float(_) | Const::Complex(_) => "?".to_owned(),
            Const::Str(s) => enc_str(&s.to_utf8_surrogatepass()),
            Const::Bytes(b) => format!("b{}", hex(b)),
        },
    }
}

/// What `tools/oracle.py ast` writes for one source, from the Rust parser.
pub fn ast_events(source: &str, warnings_as_errors: bool) -> String {
    use workflow_pyast::ast::Item;
    use workflow_pyast::errors::PyErr;
    let opts = workflow_pyast::Options {
        warnings_as_errors,
        ..Default::default()
    };
    let mut out = String::new();
    let result = workflow_pyast::run::parse_here(source, FILENAME, opts);
    let warnings = match &result {
        Ok(p) => &p.warnings,
        Err(f) => &f.warnings,
    };
    for w in warnings {
        out += &format!(
            "W {} {} {}\n",
            w.category.name(),
            w.lineno,
            hex(w.message.as_bytes())
        );
    }
    match result {
        Ok(p) => {
            for item in p.ast.walk(p.root) {
                let line = match item {
                    Item::Simple(k) => k.name().to_owned(),
                    Item::Node(id) => {
                        let n = p.ast.node(id);
                        let mut parts = vec![n.kind.name().to_owned()];
                        if n.kind.located() {
                            let l = n.loc;
                            parts.push(format!(
                                "{},{},{},{}",
                                l.lineno, l.col_offset, l.end_lineno, l.end_col_offset
                            ));
                        }
                        let constant = matches!(n.kind.name(), "Constant" | "MatchSingleton");
                        for (spec, f) in n.kind.fields().iter().zip(&n.fields) {
                            if matches!(
                                f,
                                workflow_pyast::ast::F::Node(_) | workflow_pyast::ast::F::Simple(_)
                            ) {
                                continue;
                            }
                            parts.push(format!(
                                "{}={}",
                                spec.name,
                                enc_field(f, constant && spec.name == "value")
                            ));
                        }
                        parts.join(" ")
                    }
                };
                out += &format!("N {line}\n");
            }
        }
        Err(f) => match f.err {
            PyErr::Syntax(e) => {
                let o = |v: Option<i64>| v.map_or("None".to_owned(), |v| v.to_string());
                out += &format!(
                    "E {} {} {} {} {} {}\n",
                    e.class.name(),
                    o(e.lineno),
                    o(e.offset),
                    o(e.end_lineno),
                    o(e.end_offset),
                    hex(e.msg.as_bytes())
                );
            }
            other => {
                out += &format!(
                    "X {} {}\n",
                    other.class_name(),
                    hex(other.to_string().as_bytes())
                )
            }
        },
    }
    out
}

/// Run `f` on a thread with the parser's stack size.
pub fn with_parse_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(workflow_pyast::run::PARSE_STACK_BYTES)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}
