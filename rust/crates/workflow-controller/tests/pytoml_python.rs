//! `pytoml::loads` against `tomllib.loads` of CPython 3.14: the value (its `repr`) or the class and
//! text of the error. The documents follow the grammar rules and the error messages of
//! `tomllib/_parser.py`; the rest are seeded mutations of them.
//! Skipped with a message under another Python or none (a failure when CI is "true").

#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

use python::{answers, available, report, Rng};
use serde_json::json;
use workflow_controller::pytoml::loads;

/// One document or more for each rule.
const VALID: &[&str] = &[
    // loads: statements, comments, line ends
    "",
    "\n \t\n# only a comment é\n",
    "a = 1 # c\r\nb = 2\r\n\r\n",
    "a = 1",
    // parse_key, parse_key_part
    "bare_key-1 = 1\n1234 = 2\n\"quoted é\" = 3\n'lit\"eral' = 4\n\"\" = 5",
    "a.b.c = 1\na . \"d e\" . 'f' = 2\na.b.g = 3",
    "3.14 = 1",
    // create_dict_rule
    "[a]\nx = 1\n[a.b.c]\ny = 2\n[d . \"e\"] # c\nz = 3\n[f]",
    "[a.b]\nx = 1\n[a]\ny = 2",
    // create_list_rule
    "[[a]]\nx = 1\n[[a]]\nx = 2\n[a.b]\ny = 3\n[[a.c]]\n[[a.c]]\nz = 4",
    "[[a.b]]\n[a]\nc = 1",
    "[[a]]\n[a.b]\nx = 1\n[[a]]\n[a.b]\nx = 2",
    // key_value_rule: dotted keys below a table
    "[a]\nb.c = 1\nb.d.e = 2\n[a.f]\ng.h = 3",
    // strings
    r#"a = "x\b\t\n\f\r\"\\\u00e9\U0001F600y""#,
    "a = \"tab\there 'q' é\"",
    "a = 'C:\\x\\n \"q\"\t'",
    "a = \"\"\"\nline 1\nline \"2\" \"\"x\\\n   \n\t joined \\   \n end\"\"\"",
    "a = \"\"\"\"q\"\"\"\"\nb = \"\"\"q\"\"\"\"\"\nc = \"\"\"\"\"\"",
    "a = '''\nraw \\ 'x' ''y\n'''\nb = '''q''''\nc = '''q'''''\nd = ''''''",
    // booleans
    "a = true\nb = false",
    // integers
    "a = [0, +0, -0, 1_000, -17, +99, 0xDEAD_beef, 0o755, 0b1101_0110, 0x0, 9223372036854775808]",
    "a = 0xffffffffffffffffffffffffffffffffffffffff\nb = 0o7777777777777777777777777777777\nc = 0b1",
    // floats
    "a = [1.0, 3.1415, -0.01, 5e+22, 1e06, -2E-2, 6.626e-34, 9_224_617.445_991, 0.0, -0.0, 0e0]",
    "a = [inf, +inf, -inf, nan, +nan, -nan, 1e999]",
    // dates and times
    "a = 1979-05-27T07:32:00Z\nb = 1979-05-27T00:32:00-07:00\nc = 1979-05-27t00:32:00.999999z",
    "a = 1979-05-27 07:32:00.1234567+00:00\nb = 1979-05-27T07:32:01\nc = 1979-05-27 \nd = 1979-05-27",
    "a = 07:32:00\nb = 00:32:00.999999\nc = 23:59:59.5\nd = 00:00:01",
    "a = 2000-02-29\nb = 0001-01-01T00:00:00+23:59\nc = 9999-12-31T23:59:59.999999-23:59",
    "a = [1979-05-27, 1979-05-27T07:32:00, 07:32:00]",
    // parse_array
    "a = []\nb = [ ]\nc = [1, 2, 3,]\nd = [ # c\n 1, # d\n\n [\"x\", 2.0], # e\n]",
    // parse_inline_table
    "a = {}\nb = { }\nc = { x = 1, y.z = 2, y.w = 3, \"q\" = { r = [ { s = 1 } ] } }",
    "a = [{x = 1}, {x = 2}]",
    // what the callers read
    "[project]\nname = \"x\"\nversion = \"1.2.3\"\ndynamic = [\"readme\"]\n",
    "skills.bundled.enabled=false",
    "projects={\"/a b\"={trust_level=\"untrusted\"}}",
];

/// One document or more for each error message.
const INVALID: &[&str] = &[
    // Invalid statement
    "= 1",
    "a = 1\n  é = 2",
    "\\",
    "\r",
    // Expected newline or end of document after a statement
    "a = 1 b = 2",
    "[a] b",
    "a = \"x\"y",
    "a = 01",
    "a = 1__0",
    "a = 1_",
    "a = 1.",
    "a = 1.e5",
    "a = 0x",
    "a = 0xg",
    "a = 0b12",
    "a = +0x1",
    "a = truex",
    "a = infx",
    "a = 1979-05-27T25:00:00",
    "a = 1979-05-27T07:32",
    "a = 1979-05-27T07:32:00+7:00",
    "a = 07:32:00.",
    "a = 1 \r",
    // Cannot declare ... twice
    "[a]\n[a]",
    "[a]\n[b]\n[ a ]",
    "a = {}\n[a]",
    "a = []\n[a.b]",
    "a.b.c = 1\n[a.b]",
    "[[a]]\n[a]",
    "[\"it's\".b]\n['it''s']\n[\"it's\".b]",
    // Cannot overwrite a value
    "a = 1\n[a]",
    "a = 1\n[a.b]",
    "a = 1\n[[a]]",
    "a = 1\n[[a.b]]",
    "a = 1\na = 2",
    "a = 1\na.b = 2",
    "[a]\n[[a]]",
    "[a.b]\n[a]\nb = 1",
    "a = { b = 1, b.c = 2 }",
    // Expected ']' at the end of a table declaration
    "[a",
    "[a b]",
    "[a\n]",
    // Cannot mutate immutable namespace
    "a = [1]\n[[a]]",
    "a = {b = 1}\n[[a.c]]",
    "a = {b = 1}\na.c = 2",
    "[t]\na = {b = {}}\na.b.c = 2",
    "a = { b = {}, b.c = 1 }",
    "a = { b = {c = 1}, b = 1 }",
    // Expected ']]' at the end of an array declaration
    "[[a]",
    "[[a] ]",
    "[[a",
    // Cannot redefine namespace
    "[a.b]\n[a]\nb.c = 1",
    "[a.b.c]\nz = 9\n[a]\nb.c.t = 1",
    // Expected '=' after a key in a key/value pair
    "a",
    "a b = 1",
    "a : 1",
    "a = {b}",
    // Invalid initial character for a key part
    "[]",
    "[ ]",
    "[a.]",
    "[.a]",
    "a. = 1",
    "a..b = 1",
    "[[]]",
    "[é]",
    "a = {,}",
    "a = {b = 1,}",
    "a = { b = 1,\n c = 2 }",
    // Unclosed array, Unclosed inline table
    "a = [1 2]",
    "a = [1",
    "a = [1, 2\nb = 3",
    "a = {b = 1",
    "a = {b = 1 c = 2}",
    "a = {b = 1\n}",
    // Duplicate inline table key
    "a = {b = 1, b = 2}",
    "a = {b.c = 1, b.c = 2}",
    "a = {b.c = 1, b = 2}",
    "a = {\"it's\" = 1, \"it's\" = 2}",
    // Unescaped '\' in a string
    r#"a = "\x41""#,
    r#"a = "\é""#,
    r#"a = "\ ""#,
    r#"a = "\"#,
    "a = \"\"\"x \\ y\"\"\"",
    "a = \"\"\"x\\",
    // Invalid hex value
    r#"a = "\u12""#,
    r#"a = "\u12g4""#,
    r#"a = "\U0001F60""#,
    r#"a = "\u00é9""#,
    r#"a = "\u"#,
    r#"a = "\u+123""#,
    // Escaped character is not a Unicode scalar value
    r#"a = "\ud800""#,
    r#"a = "\U00110000" "#,
    r#"a = "\UFFFFFFFF""#,
    // Expected "'", Expected "'''"
    "a = 'x",
    "a = '''x''",
    "'a = 1",
    // Found invalid character
    "# a\u{1}b",
    "# a\rb",
    "a = 'x\ny'",
    "a = 'é\u{7f}'",
    "a = '''x\u{0}'''",
    "a = [ # \u{b}\n]",
    // Unterminated string
    "a = \"x",
    "a = \"\"\"x\"\"",
    "a = \"\"\"x\\ ",
    "\"a = 1",
    // Illegal character
    "a = \"x\ny\"",
    "a = \"\u{1f}\"",
    "a = \"\"\"x\ry\"\"\"",
    "a = \"\"\"\u{7f}\"\"\"",
    // Invalid date or datetime
    "a = 2023-02-29",
    "\nab = 0000-01-01",
    "a = 2023-04-31T00:00:00Z",
    "a = 1900-02-29 01:02:03",
    // Invalid value
    "a =",
    "a = \n1",
    "a = é",
    "a = [,]",
    "a = [1,,2]",
    "a = .5",
    "a = _1",
    "a = +",
    "a = True",
    "a = i",
    "a = -",
    "a = #",
];

const ALPHABET: &[char] = &[
    '"', '\'', '\\', '=', '.', ',', '[', ']', '{', '}', '#', ' ', '\t', '\n', '\r', '0', '1', '9',
    '_', '-', '+', ':', 'a', 'b', 'e', 'x', 'u', 'T', 'Z', 'é', '😀', '\u{7f}',
];

fn compare(corpus: &[String]) {
    let script = r#"
import tomllib
for t in CASES:
    try:
        out.append(["ok", repr(tomllib.loads(t))])
    except (ValueError, RecursionError) as e:
        out.append([type(e).__name__, str(e)])
"#;
    let cases: Vec<_> = corpus.iter().map(|t| json!(t)).collect();
    let mut differences = Vec::new();
    for (text, want) in corpus.iter().zip(answers(script, &cases)) {
        let got = match loads(text) {
            Ok(value) => json!(["ok", value.py_repr().unwrap()]),
            Err(e) => json!([e.class_name(), e.message()]),
        };
        if got != want {
            differences.push(format!("{text:?}\n  rust {got}\n  py   {want}"));
        }
    }
    report(corpus.len(), &differences);
}

#[test]
fn every_rule_and_message() {
    if !available() {
        return;
    }
    // The lists are what they say.
    for text in VALID {
        assert!(loads(text).is_ok(), "{text:?}");
    }
    for text in INVALID {
        assert!(loads(text).is_err(), "{text:?}");
    }

    let mut corpus: Vec<String> = [VALID, INVALID]
        .concat()
        .iter()
        .map(|t| t.to_string())
        .collect();
    for digits in [4300, 4301] {
        corpus.push(format!("a = {}", "7".repeat(digits)));
        corpus.push(format!("a = -{}", "7_7".repeat(digits / 2)));
        corpus.push(format!("a = 0.{}", "7".repeat(digits)));
    }
    for n in [496, 497, 498, 600] {
        corpus.push(format!("a = {}{}", "[".repeat(n), "]".repeat(n)));
    }
    for n in [330, 331, 332, 400] {
        corpus.push(format!("a = {}1{}", "{b = ".repeat(n), "}".repeat(n)));
    }
    corpus.push(format!("{} = 1", vec!["a"; 1000].join(".")));
    corpus.push(format!("{} = 1", vec!["a"; 1001].join(".")));
    compare(&corpus);
}

#[test]
fn mutated_documents() {
    if !available() {
        return;
    }
    let mut rng = Rng(1);
    let documents = [VALID, INVALID].concat();
    let mut corpus = Vec::new();
    for _ in 0..4000 {
        let text = if rng.below(3) == 0 {
            // Two documents in one: their tables and keys meet.
            format!("{}\n{}", rng.pick(&documents), rng.pick(&documents))
        } else {
            rng.pick(&documents).to_string()
        };
        corpus.push(rng.mutate(&text, ALPHABET));
    }
    compare(&corpus);
}

/// Namespaces: random tables, arrays of tables and dotted keys over three names.
#[test]
fn random_namespaces() {
    if !available() {
        return;
    }
    let mut rng = Rng(2);
    let mut corpus = Vec::new();
    for _ in 0..1500 {
        let mut text = String::new();
        for _ in 0..2 + rng.below(6) {
            let parts: Vec<&str> = (0..=rng.below(3))
                .map(|_| *rng.pick(&["a", "b", "c"]))
                .collect();
            let key = parts.join(".");
            text += &match rng.below(8) {
                0 | 1 => format!("[{key}]\n"),
                2 | 3 => format!("[[{key}]]\n"),
                4 => format!("{key} = {{b = 1, c.a = 2}}\n"),
                5 => format!("{key} = [{{a = 1}}]\n"),
                6 => format!("a = {{b.{key} = 1, {key} = {{}}, b.c = 2}}\n"),
                _ => format!("{key} = 1\n"),
            };
        }
        corpus.push(text);
    }
    compare(&corpus);
}

#[test]
fn equality_of_dates_and_times() {
    if !available() {
        return;
    }
    let values = [
        "1979-05-27",
        "1979-05-27T00:00:00",
        "1979-05-27T00:00:00Z",
        "1979-05-27T00:00:00+00:00",
        "1979-05-27T01:30:00+01:30",
        "1979-05-26T23:00:00-01:00",
        "1979-05-26T23:00:00",
        "2000-02-29T23:30:00-00:30",
        "2000-03-01T00:00:00Z",
        "2001-01-01T00:00:00+00:01",
        "2000-12-31T23:59:00Z",
        "0001-01-01T00:00:00+01:00",
        "00:00:00",
        "00:00:00.000001",
        "0",
        "\"1979-05-27\"",
    ];
    let mut cases = Vec::new();
    for a in values {
        for b in values {
            cases.push(json!(format!("a = {a}\nb = {b}")));
        }
    }
    let script = "import tomllib\nfor t in CASES:\n    d = tomllib.loads(t)\n    out.append(d['a'] == d['b'])";
    let mut differences = Vec::new();
    for (case, want) in cases.iter().zip(answers(script, &cases)) {
        let d = loads(case.as_str().unwrap()).unwrap();
        if json!(d.get("a") == d.get("b")) != want {
            differences.push(format!("{case}: py {want}"));
        }
    }
    report(cases.len(), &differences);
}
