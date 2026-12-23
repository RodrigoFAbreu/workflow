//! `value::loads`, the writers, `repr` and `==` against `json` of CPython 3.14.
//! Skipped with a message under another Python or none (a failure when CI is "true").

mod python;

use python::{answers, available, report, Rng};
use serde_json::json;
use workflow_pyvalue::value::{
    dict_from_pairs, dumps_with, duplicate_keys, loads, loads_bytes, loads_with_pairs_hook,
    DumpOptions, HookError, LoadsBytesError, LoadsError, Pairs, Value,
};

const LOADS: &str = r#"
def answer(load, arg):
    try:
        v = load(arg)
    except RecursionError:
        return ["RecursionError", ""]
    except ValueError as e:
        return [type(e).__name__, str(e)]
    try:
        json.dumps(v, ensure_ascii=False).encode()
    except UnicodeEncodeError:
        return ["surrogate", ""]
    return ["ok", json.dumps(v), json.dumps(v, sort_keys=True), json.dumps(v, indent=2),
            json.dumps(v, indent=2, sort_keys=True), json.dumps(v, sort_keys=True, separators=(",", ":")),
            json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False),
            json.dumps(v, ensure_ascii=False), repr(v)]
"#;

const RAW_COMPACT_SORTED: DumpOptions = DumpOptions {
    ensure_ascii: false,
    ..DumpOptions::COMPACT_SORTED
};
const RAW: DumpOptions = DumpOptions {
    ensure_ascii: false,
    ..DumpOptions::DEFAULT
};

fn texts(value: &Value) -> serde_json::Value {
    let mut out = vec!["ok".to_string()];
    for options in [
        DumpOptions::DEFAULT,
        DumpOptions::SORTED,
        DumpOptions::INDENT2,
        DumpOptions::INDENT2_SORTED,
        DumpOptions::COMPACT_SORTED,
        RAW_COMPACT_SORTED,
        RAW,
    ] {
        out.push(dumps_with(value, &options).unwrap());
    }
    out.push(value.py_repr().unwrap());
    json!(out)
}

fn answer(result: Result<Value, LoadsError>) -> serde_json::Value {
    match result {
        Ok(value) => texts(&value),
        Err(LoadsError::OutOfDomain(m)) if m.contains("surrogate") => json!(["surrogate", ""]),
        Err(e) => json!([e.class_name(), e.message()]),
    }
}

const DOCUMENTS: &[&str] = &[
    "",
    " \n\t\r",
    "\u{feff}{}",
    "null",
    "[true, false, null]",
    "{\"b\": [1, -2, {\"z\": \"é\", \"a\": 1.5}], \"a\": {}, \"c\": [], \"\": [[]]}",
    "[NaN, Infinity, -Infinity, -0.0, 0.0, -0, 0]",
    "[1e5, 1E5, 1e+5, 1e-5, 0.0001, 0.00001, 1e15, 1e16, 1e17, 123456789012345680.0]",
    "[1e308, 1.7976931348623157e308, 1.7976931348623159e308, 1e309, -1e999, 1e-999, 5e-324, 2e-324]",
    "[9007199254740993, 9007199254740993.0, 0.1, 0.30000000000000004, 1.0, 100.0]",
    "[123456789012345678901234567890, -123456789012345678901234567890]",
    "{\"a\": 1, \"b\": 2, \"a\": {\"c\": 1, \"c\": 2}, \"b\": 3, \"d\": 4}",
    "\"\\\"\\\\\\/\\b\\f\\n\\r\\t\\u00e9\\ud83d\\ude00\"",
    "[\"\\ud83d\\ude00\", \"\\ud83d\", \"\\ude00\", \"\\ud83d\\u0041\"]",
    "\"\\ud83d\\ude0\"",
    "{\"\\ud800\": 1, \"\\ud801\": 2}",
    "\"\u{7f}\u{80}\u{2028}\u{ffff}\u{10000}\u{10ffff}é\"",
    "{\"\u{ffff}\": 1, \"\u{10000}\": 2, \"é\": 3, \"z\": 4, \"Z\": 5}",
    "\"a\u{1f}\"",
    "\"a\\x\"",
    "\"a\\u12g4\"",
    "\"a\\u+123\"",
    "\"é\n\"",
    "{\"é\":\n 1,\n}",
    "[1,\n 2,]",
    "{\"a\" 1}",
    "{a: 1}",
    "{'a': 1}",
    "[1 2]",
    "[1, , 2]",
    "{} {}",
    "[1]]",
    "01",
    "1.",
    ".5",
    "+1",
    "-",
    "1e",
    "1e+",
    "1.5.2",
    "-Infinit",
    "nan",
    "tru",
    "0x10",
];

/// A random document: every kind of value, small keys so that some repeat.
fn document(rng: &mut Rng, depth: usize) -> String {
    let space = |rng: &mut Rng| *rng.pick(&["", "", "", " ", "\n", "\t "]);
    let kinds = if depth == 0 { 6 } else { 10 };
    match rng.below(kinds) {
        0 => rng
            .pick(&["null", "true", "false", "NaN", "Infinity", "-Infinity"])
            .to_string(),
        1 => (rng.next() as i64 >> rng.below(64)).to_string(),
        2 => {
            let x = f64::from_bits(rng.next());
            if x.is_finite() {
                format!("{x:e}")
            } else {
                "1e400".to_string()
            }
        }
        3 => format!(
            "{}{}.{}",
            rng.pick(&["", "-"]),
            rng.below(100_000),
            rng.below(1_000_000)
        ),
        4 => format!("{}E{}", rng.below(1000), rng.below(60) as i64 - 30),
        5 => string(rng),
        6 | 7 => {
            let items: Vec<String> = (0..rng.below(5))
                .map(|_| format!("{}{}", space(rng), document(rng, depth - 1)))
                .collect();
            format!("[{}{}]", items.join(","), space(rng))
        }
        _ => {
            let items: Vec<String> = (0..rng.below(6))
                .map(|_| {
                    let key = if rng.below(2) == 0 {
                        format!("\"{}\"", rng.pick(&["a", "b", "é", "Z", "\u{10000}"]))
                    } else {
                        string(rng)
                    };
                    format!("{key}{}:{}", space(rng), document(rng, depth - 1))
                })
                .collect();
            format!("{{{}{}}}", items.join(","), space(rng))
        }
    }
}

fn string(rng: &mut Rng) -> String {
    let parts = [
        "a",
        "B",
        " ",
        "'",
        "é",
        "\u{7f}",
        "\u{2028}",
        "\u{ffff}",
        "😀",
        "\\\"",
        "\\\\",
        "\\n",
        "\\/",
        "\\u00e9",
        "\\u0000",
        "\\uD83D\\uDE00",
    ];
    let body: String = (0..rng.below(6)).map(|_| *rng.pick(&parts)).collect();
    format!("\"{body}\"")
}

const ALPHABET: &[char] = &[
    '"', '\\', ',', ':', '{', '}', '[', ']', ' ', '\n', '0', '1', '9', '.', 'e', 'E', '-', '+',
    'u', 'n', 'N', 'I', 'é', '😀', '\u{1}',
];

fn corpus(rng: &mut Rng) -> Vec<String> {
    let mut out: Vec<String> = DOCUMENTS.iter().map(|d| d.to_string()).collect();
    for digits in [4299, 4300, 4301] {
        out.push("7".repeat(digits));
        out.push(format!("[-{}, x", "7".repeat(digits)));
        out.push(format!("0.{}", "7".repeat(digits)));
    }
    for depth in [100, 999, 1000] {
        out.push(format!("{}1.5{}", "[".repeat(depth), "]".repeat(depth)));
        out.push(format!("{}x", "{\"a\": ".repeat(depth)));
        out.push("[".repeat(depth + 100));
    }
    for document in DOCUMENTS {
        for _ in 0..15 {
            out.push(rng.mutate(document, ALPHABET));
        }
    }
    for _ in 0..1200 {
        let text = document(rng, 4);
        out.push(rng.mutate(&text, ALPHABET));
        out.push(text);
    }
    out
}

fn compare(cases: &[serde_json::Value], script: &str, rust: impl Fn(usize) -> serde_json::Value) {
    let want = answers(script, cases);
    let mut differences = Vec::new();
    for (i, want) in want.iter().enumerate() {
        let got = rust(i);
        if got != *want {
            differences.push(format!("{}\n  rust {got}\n  py   {want}", cases[i]));
        }
    }
    report(cases.len(), &differences);
}

#[test]
fn text_documents() {
    if !available() {
        return;
    }
    let corpus = corpus(&mut Rng(1));
    let cases: Vec<_> = corpus.iter().map(|t| json!(t)).collect();
    let script = format!("{LOADS}\nout = [answer(json.loads, t) for t in CASES]");
    compare(&cases, &script, |i| answer(loads(&corpus[i])));
}

#[test]
fn duplicate_key_hook() {
    if !available() {
        return;
    }
    let mut rng = Rng(2);
    let mut corpus: Vec<String> = DOCUMENTS.iter().map(|d| d.to_string()).collect();
    for _ in 0..500 {
        let text = document(&mut rng, 4);
        corpus.push(rng.mutate(&text, ALPHABET));
        corpus.push(text);
    }
    // As controller/settings.py has it, but for the exception class.
    let script = format!(
        r#"{LOADS}
def hook(pairs):
    keys = [key for key, _ in pairs]
    duplicates = sorted({{key for key in keys if keys.count(key) > 1}})
    if duplicates:
        raise KeyError(duplicates)
    return dict(pairs)
for t in CASES:
    try:
        out.append(answer(lambda t: json.loads(t, object_pairs_hook=hook), t))
    except KeyError as e:
        out.append(["hook", e.args[0]])
"#
    );
    let hook = |pairs: Pairs| match duplicate_keys(&pairs) {
        repeated if repeated.is_empty() => Ok(dict_from_pairs(pairs)),
        repeated => Err(repeated),
    };
    let cases: Vec<_> = corpus.iter().map(|t| json!(t)).collect();
    compare(&cases, &script, |i| {
        match loads_with_pairs_hook(&corpus[i], hook) {
            Err(HookError::Hook(repeated)) => json!(["hook", repeated]),
            Err(HookError::Loads(e)) => answer(Err(e)),
            Ok(value) => answer(Ok(value)),
        }
    });
}

#[test]
fn byte_documents() {
    if !available() {
        return;
    }
    let mut rng = Rng(3);
    let mut corpus: Vec<Vec<u8>> = vec![
        b"\xef\xbb\xbf\xef\xbb\xbf1".to_vec(),
        b"\xef\xbb\xbf\"\xff\"".to_vec(),
        b"\"a\xed\xa0\x80b\xff\"".to_vec(),
        b"\"\xed\xa0\"".to_vec(),
        b"\0".to_vec(),
        b"1\0".to_vec(),
        b"\x001".to_vec(),
        b"\x00\x00\x001".to_vec(),
        b"1\0\0".to_vec(),
        b"\xff\xfe".to_vec(),
        b"\xff\xfe1".to_vec(),
    ];
    for _ in 0..400 {
        let text = document(&mut rng, 3);
        let mut bytes: Vec<u8> = match rng.below(6) {
            0 => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            1 => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            2 => text
                .chars()
                .flat_map(|c| (c as u32).to_le_bytes())
                .collect(),
            3 => text
                .chars()
                .flat_map(|c| (c as u32).to_be_bytes())
                .collect(),
            4 => [b"\xef\xbb\xbf", text.as_bytes()].concat(),
            _ => text.into_bytes(),
        };
        corpus.push(bytes.clone());
        let at = rng.below(bytes.len());
        bytes[at] = rng.next() as u8;
        corpus.push(bytes);
    }
    let script = format!("{LOADS}\nout = [answer(json.loads, bytes(b)) for b in CASES]");
    let cases: Vec<_> = corpus.iter().map(|b| json!(b)).collect();
    compare(&cases, &script, |i| match loads_bytes(&corpus[i]) {
        Ok(value) => answer(Ok(value)),
        Err(LoadsBytesError::Loads(e)) => answer(Err(e)),
        Err(LoadsBytesError::Unicode(e)) => json!(["UnicodeDecodeError", e.to_string()]),
        Err(LoadsBytesError::Codec(e)) => json!(["UnicodeDecodeError", e.to_string()]),
    });
}

#[test]
fn equality() {
    if !available() {
        return;
    }
    let mut rng = Rng(4);
    let pool = [
        "null",
        "true",
        "false",
        "0",
        "1",
        "1.0",
        "0.0",
        "-0.0",
        "NaN",
        "Infinity",
        "\"1\"",
        "\"\"",
        "[]",
        "{}",
        "9007199254740992",
        "9007199254740993",
        "9007199254740992.0",
        "1e22",
        "10000000000000000000000",
        "10000000000000000000001",
        "1e400",
        "1.5",
    ];
    let item = |rng: &mut Rng| {
        let x = *rng.pick(&pool);
        let y = *rng.pick(&pool);
        match rng.below(6) {
            0 => format!("[{x}, {y}]"),
            1 => format!("{{\"a\": {x}, \"b\": {y}}}"),
            2 => format!("{{\"b\": {y}, \"a\": [{x}]}}"),
            3 => format!("{{\"b\": {y}, \"a\": {x}}}"),
            _ => x.to_string(),
        }
    };
    let mut pairs = Vec::new();
    for a in pool {
        for b in pool {
            pairs.push((a.to_string(), b.to_string()));
            pairs.push((
                format!("{{\"x\": {a}, \"y\": 1}}"),
                format!("{{\"y\": true, \"x\": {b}}}"),
            ));
        }
    }
    for _ in 0..500 {
        pairs.push((item(&mut rng), item(&mut rng)));
    }
    let cases: Vec<_> = pairs.iter().map(|(a, b)| json!([a, b])).collect();
    let script = "out = [json.loads(a) == json.loads(b) for a, b in CASES]";
    compare(&cases, script, |i| {
        json!(loads(&pairs[i].0).unwrap() == loads(&pairs[i].1).unwrap())
    });
}
