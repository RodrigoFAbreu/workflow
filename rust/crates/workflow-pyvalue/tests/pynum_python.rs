//! `pynum` against CPython 3.14: `repr`, `float(str)`, the format codes, `round`, arithmetic,
//! comparison, `sum` and `statistics.fmean`.
//! Skipped with a message under another Python or none (a failure when CI is "true").

mod python;

use std::cmp::Ordering;

use python::{answers, available, report, Rng};
use serde_json::json;
use workflow_core::errors::WorkflowError;
use workflow_pyvalue::pynum::*;

/// Reads a case's numbers (`"i123"`, or `"f"` and the bits of a float) and shows a result.
const PRELUDE: &str = r#"
import math, statistics, struct
def num(t):
    return int(t[1:]) if t[0] == "i" else struct.unpack("<d", struct.pack("<Q", int(t[1:])))[0]
def show(f):
    try:
        r = f()
    except (ValueError, OverflowError) as e:
        return ("ValueError" if isinstance(e, ValueError) else "OverflowError") + ": " + str(e)
    return r if isinstance(r, str) else repr(r)
"#;

fn show<T>(result: Result<T, WorkflowError>, text: impl Fn(T) -> String) -> String {
    match result {
        Ok(value) => text(value),
        Err(e) => format!("{}: {}", e.class(), e.message()),
    }
}

fn encode(n: &Num) -> String {
    match n {
        Num::Int(n) => format!("i{n}"),
        Num::Float(x) => format!("f{}", x.to_bits()),
    }
}

fn compare(cases: &[serde_json::Value], script: &str, rust: impl Fn(usize) -> serde_json::Value) {
    let want = answers(&format!("{PRELUDE}{script}"), cases);
    let mut differences = Vec::new();
    for (i, want) in want.iter().enumerate() {
        let got = rust(i);
        if got != *want {
            differences.push(format!("{}\n  rust {got}\n  py   {want}", cases[i]));
        }
    }
    report(cases.len(), &differences);
}

const EDGE_FLOATS: &[f64] = &[
    0.0,
    -0.0,
    0.5,
    1.5,
    2.5,
    -0.5,
    -1.5,
    -2.5,
    0.4,
    -0.4,
    0.05,
    0.15,
    0.25,
    0.35,
    0.125,
    0.375,
    2.675,
    1.005,
    1e-4,
    9.9999e-5,
    1e-5,
    1e15,
    1e16,
    9999999999999998.0,
    1e17,
    1e21,
    1e22,
    1e23,
    123456.5,
    999999.5,
    999999.4,
    99999.95,
    1234567.0,
    0.0001234565,
    100000.0,
    1000000.0,
    999.995,
    999.5,
    1000.0,
    12345678.9,
    85.0,
    14.285714285714285,
    0.0005,
    0.0015,
    1.0000005,
    0.0000005,
    0.1,
    0.2,
    0.30000000000000004,
    1e308,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    5e-324,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    4503599627370495.5,
    4503599627370497.5,
    9007199254740993.0,
    2e23,
    5.684341886080802e-14,
];

/// Floats of every size, and many where a rounding can tie.
fn float(rng: &mut Rng) -> f64 {
    let sign = if rng.below(4) == 0 { -1.0 } else { 1.0 };
    sign * match rng.below(6) {
        0 => f64::from_bits(rng.next()),
        1 => rng.below(1_000_000) as f64 / 1000.0,
        // Exact ties in base two.
        2 => rng.below(1 << 20) as f64 / f64::from(1u32 << rng.below(12)),
        // Decimal ties that are not exact in base two.
        3 => (rng.below(100_000) * 10 + 5) as f64 / 10f64.powi(rng.below(14) as i32),
        4 => rng.next() as f64 / 2f64.powi(rng.below(100) as i32),
        _ => rng.below(100_000_000) as f64,
    }
}

fn int(rng: &mut Rng) -> String {
    let n = rng.next() as i64;
    match rng.below(5) {
        0 => (n >> 40).to_string(),
        1 => n.to_string(),
        2 => (i128::from(n) * i128::from(rng.next())).to_string(),
        // Around the end of the exact integers of a float.
        3 => ((1i64 << 53) + rng.below(9) as i64 - 4).to_string(),
        _ => (rng.below(2000) as i64 - 1000).to_string(),
    }
}

fn num(rng: &mut Rng) -> Num {
    if rng.below(2) == 0 {
        Num::Int(int(rng))
    } else {
        Num::Float(float(rng))
    }
}

#[test]
fn one_float() {
    if !available() {
        return;
    }
    let mut floats = EDGE_FLOATS.to_vec();
    // Every power of two: there the gaps to the two neighbours differ.
    for exponent in 1..2047u64 {
        floats.push(f64::from_bits(exponent << 52));
    }
    let mut rng = Rng(1);
    floats.extend((0..2000).map(|_| float(&mut rng)));
    let script = r#"
for t in CASES:
    x = num(t)
    out.append([repr(x), f"{x:g}", f"{x:.0f}", f"{x:.1f}", f"{x:.2f}", f"{x:,.0f}", f"{x:,.2f}", f"{x:,}",
                show(lambda: round(x)), repr(round(x, 2)), repr(round(x, 3)), repr(round(x, 6)),
                repr(round(x, 12)), math.isfinite(x)])
"#;
    let cases: Vec<_> = floats
        .iter()
        .map(|x| json!(encode(&Num::Float(*x))))
        .collect();
    compare(&cases, script, |i| {
        let x = floats[i];
        let n = Num::Float(x);
        json!([
            float_repr(x),
            format_g(x),
            format_fixed(x, 0),
            format_fixed(x, 1),
            format_fixed(x, 2),
            format_fixed_grouped(x, 0),
            format_fixed_grouped(x, 2),
            n.format_grouped().unwrap(),
            show(round_to_int(x), |n| n),
            float_repr(round_ndigits(x, 2)),
            float_repr(round_ndigits(x, 3)),
            float_repr(round_ndigits(x, 6)),
            float_repr(round_ndigits(x, 12)),
            n.is_finite().unwrap(),
        ])
    });
}

#[test]
fn float_of_str() {
    if !available() {
        return;
    }
    let mut texts: Vec<String> = [
        "",
        " ",
        "1",
        " 1.5\n",
        "\u{b}1\u{c}",
        "\u{1c}1",
        "\u{a0}1\u{2003}",
        "+1",
        "--1",
        "1_000.5",
        "1__0",
        "_1",
        "1_",
        "1_.5",
        "1._5",
        "1e1_0",
        "1_e1",
        "1.",
        ".5",
        ".",
        "1e",
        "1e+",
        "e5",
        "1e999",
        "-1e999",
        "1e-999",
        "inf",
        "+Infinity",
        "-iNf",
        "infinit",
        "nan",
        "-NaN",
        "nan1",
        "0x10",
        "1 2",
        "1\0",
        "\u{661}.\u{665}",
        "\u{b2}",
        "é",
        "'",
        "'\"",
        "½",
        "1d5",
        "1f",
    ]
    .iter()
    .map(|t| t.to_string())
    .collect();
    texts.push("9".repeat(5000));
    texts.push(format!("0.{}1", "0".repeat(400)));
    let mut rng = Rng(2);
    let alphabet: Vec<char> = "001234567899..__eE+- \u{661}\u{2003}infa".chars().collect();
    for _ in 0..700 {
        let len = rng.below(8);
        texts.push((0..len).map(|_| *rng.pick(&alphabet)).collect());
        let x = format!("{:e}", float(&mut rng));
        texts.push(rng.mutate(&x, &alphabet));
    }
    let cases: Vec<_> = texts.iter().map(|t| json!(t)).collect();
    let script = "out = [show(lambda: float(t)) for t in CASES]";
    compare(&cases, script, |i| {
        json!(show(float_from_str(&texts[i]), float_repr))
    });
}

#[test]
fn two_numbers() {
    if !available() {
        return;
    }
    let mut rng = Rng(3);
    let huge = |digits: usize| Num::Int(format!("-1{}", "0".repeat(digits)));
    let mut pairs = vec![
        (huge(308), Num::from(0.5)),
        (huge(309), Num::from(0.5)),
        (Num::from(2.0), huge(400)),
        (huge(312), huge(20)),
        (huge(310), Num::from(f64::INFINITY)),
        (Num::from(f64::NAN), Num::from(0)),
        // The last integer that still rounds to a float, and the next one.
        (Num::Int(format!("{:.0}", f64::MAX)), Num::from(i64::MAX)),
    ];
    for _ in 0..1500 {
        let a = num(&mut rng);
        // Often the same value in the other type, or the next integer.
        let b = match (&a, rng.below(3)) {
            (Num::Int(n), 0) => Num::Float(n.parse().unwrap()),
            (Num::Float(x), 0) if x.is_finite() => Num::Int(round_to_int(*x).unwrap()),
            _ => num(&mut rng),
        };
        pairs.push((a, b));
    }
    let divisors: Vec<u32> = (0..pairs.len())
        .map(|i| [1000, 4, 3, 7, 60, u32::MAX][i % 6])
        .collect();
    let script = r#"
for a, b, d in CASES:
    a, b = num(a), num(b)
    out.append([a < b, a == b, a > b, show(lambda: a + b), show(lambda: a * b), show(lambda: a / d),
                show(lambda: float(a)), show(lambda: f"{a:.0f}"), show(lambda: f"{a:,}"), show(lambda: round(a)),
                show(lambda: round(a, 6)), show(lambda: math.isfinite(a)), show(lambda: str(a))])
"#;
    let cases: Vec<_> = pairs
        .iter()
        .zip(&divisors)
        .map(|((a, b), d)| json!([encode(a), encode(b), d]))
        .collect();
    compare(&cases, script, |i| {
        let (a, b) = &pairs[i];
        let text = |n: Num| n.text().unwrap();
        let order = a.compare(b);
        assert_eq!(order, b.compare(a).map(Ordering::reverse));
        json!([
            order == Some(Ordering::Less),
            order == Some(Ordering::Equal),
            order == Some(Ordering::Greater),
            show(a.add(b), text),
            show(a.mul(b), text),
            show(a.div(divisors[i]), float_repr),
            show(a.to_f64(), float_repr),
            show(a.to_f64(), |x| format_fixed(x, 0)),
            show(a.format_grouped(), |t| t),
            show(a.round(), |t| t),
            text(a.round_ndigits(6)),
            show(a.is_finite(), |f| if f { "True" } else { "False" }
                .to_string()),
            show(a.text(), |t| t),
        ])
    });
}

#[test]
fn sums_and_means() {
    if !available() {
        return;
    }
    let mut rng = Rng(4);
    let floats = |xs: &[f64]| xs.iter().map(|x| Num::Float(*x)).collect::<Vec<_>>();
    let mut lists = vec![
        vec![],
        floats(&[0.1; 10]),
        floats(&[-0.0]),
        floats(&[1e100, 1.0, -1e100]),
        floats(&[1e308, 1e308, -1e308]),
        floats(&[f64::INFINITY, 1.0]),
        floats(&[f64::INFINITY, f64::NEG_INFINITY]),
        floats(&[f64::NAN, 1.0]),
        floats(&[1e16, 1.0, 1e-16]),
        // Past 64 bits before the first float: CPython's plain additions from there on.
        vec![
            Num::from(i64::MAX),
            Num::from(1),
            Num::from(0.1),
            Num::from(0.2),
            Num::from(-9.3e18),
        ],
        vec![Num::from(0.1), Num::Int(format!("1{}", "0".repeat(400)))],
        vec![Num::from(i64::MIN), Num::from(-1), Num::from(1)],
    ];
    for i in 0..1200 {
        let len = rng.below(12);
        lists.push(match i % 4 {
            0 => (0..len).map(|_| num(&mut rng)).collect(),
            1 => (0..len).map(|_| Num::Int(int(&mut rng))).collect(),
            // Percentages, as the usage ledger holds them.
            2 => (0..len)
                .map(|_| Num::Float(rng.below(1000) as f64 / 10.0))
                .collect(),
            _ => (0..len)
                .map(|k| match k % 3 {
                    0 => Num::from(rng.below(100) as i64),
                    _ => Num::Float(float(&mut rng) / 1e3),
                })
                .collect(),
        });
    }
    let script = r#"
for ts in CASES:
    xs = [num(t) for t in ts]
    out.append([show(lambda: sum(xs)), show(lambda: statistics.fmean(xs))])
"#;
    let cases: Vec<_> = lists
        .iter()
        .map(|l| json!(l.iter().map(encode).collect::<Vec<_>>()))
        .collect();
    compare(&cases, script, |i| {
        json!([
            show(sum(&lists[i]), |n| n.text().unwrap()),
            show(fmean(&lists[i]), float_repr)
        ])
    });
}
