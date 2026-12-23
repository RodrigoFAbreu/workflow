//! Python's number formatting and arithmetic: `repr(float)`, `round`, `sum` and format codes (D-032).
//!
//! Only what the ported programs use. [`Num`] is a Python `int` or `float` where the Python code
//! takes either, as with a figure read from JSON. Errors carry CPython's class and text.
//!
//! Rust's own `f64` parser and formatter do the conversions: both are exact (a decimal is correctly
//! rounded, with ties to even on the exact value), as CPython's `dtoa.c` is. The one difference, a
//! tie between two shortest texts, is handled in [`float_repr`]. `tests/pynum_python.rs` compares
//! them.

use std::cmp::Ordering;

use workflow_core::errors::WorkflowError;
use workflow_core::json::{JsonError, MAX_INT_DIGITS};
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::{int_of_digits, is_decimal, is_space, py_repr_str};

use crate::value::Value;

fn overflow(message: &str) -> WorkflowError {
    WorkflowError::builtin("OverflowError", message)
}

fn value_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("ValueError", message)
}

// ---- text of an int ----

/// `str(n)` of the canonical decimal text `n`: a `ValueError` over the 4300-digit limit.
pub fn int_text(n: &str) -> Result<&str, WorkflowError> {
    if n.trim_start_matches('-').len() > MAX_INT_DIGITS {
        return Err(value_error(JsonError::IntegerTooLargeToWrite.to_string()));
    }
    Ok(n)
}

fn parse_int(n: &str) -> PyInt {
    PyInt {
        neg: n.starts_with('-'),
        digits: n.trim_start_matches('-').to_string(),
    }
}

/// The canonical text of a sign and digits.
fn canonical(neg: bool, digits: &str) -> String {
    match digits.trim_start_matches('0') {
        "" => "0".to_string(),
        digits if neg => format!("-{digits}"),
        digits => digits.to_string(),
    }
}

/// `float(n)`: correctly rounded, an `OverflowError` past the largest float.
fn int_to_f64(n: &str) -> Result<f64, WorkflowError> {
    let x: f64 = n.parse().expect("decimal digits are a float literal");
    if x.is_infinite() {
        return Err(overflow("int too large to convert to float"));
    }
    Ok(x)
}

fn add_ints(a: &str, b: &str) -> String {
    let (a, b) = (parse_int(a), parse_int(b));
    let magnitude = |x: &PyInt| PyInt {
        neg: false,
        digits: x.digits.clone(),
    };
    let (large, small) = if magnitude(&a) >= magnitude(&b) {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let sign = if a.neg == b.neg { 1 } else { -1 };
    let mut out = Vec::with_capacity(large.digits.len() + 1);
    let mut carry = 0i8;
    let mut addend = small.digits.bytes().rev();
    for d in large.digits.bytes().rev() {
        let other = addend.next().map_or(0, |d| (d - b'0') as i8);
        let t = (d - b'0') as i8 + sign * other + carry;
        carry = t.div_euclid(10);
        out.push(b'0' + t.rem_euclid(10) as u8);
    }
    out.push(b'0' + carry as u8);
    let digits: String = out.iter().rev().map(|&d| char::from(d)).collect();
    canonical(large.neg, &digits)
}

fn mul_ints(a: &str, b: &str) -> String {
    let (a, b) = (parse_int(a), parse_int(b));
    let mut out = vec![0u64; a.digits.len() + b.digits.len()];
    for (i, x) in a.digits.bytes().rev().enumerate() {
        let mut carry = 0;
        for (j, y) in b.digits.bytes().rev().enumerate() {
            let t = out[i + j] + u64::from(x - b'0') * u64::from(y - b'0') + carry;
            out[i + j] = t % 10;
            carry = t / 10;
        }
        out[i + b.digits.len()] += carry;
    }
    let digits: String = out
        .iter()
        .rev()
        .map(|&d| char::from(b'0' + d as u8))
        .collect();
    canonical(a.neg != b.neg, &digits)
}

// ---- float text ----

/// `repr(x)`: the shortest digits that read back, an exponent below 1e-04 and from 1e+16 on.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let text = shortest(x);
    let (mantissa, exponent) = split_exponent(&text);
    if !(-4..16).contains(&exponent) {
        return format!("{mantissa}e{}", exponent_text(exponent));
    }
    // The same digits without an exponent.
    let sign = if x.is_sign_negative() { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }
    let point = exponent as usize + 1;
    if digits.len() > point {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    } else {
        format!("{sign}{digits:0<point$}.0")
    }
}

/// The shortest digits that read back as `x`, as `{:e}` writes them. When two texts of that length
/// are equally near, `dtoa.c` takes the one with an even last digit and Rust the larger one, so the
/// digits are rounded again, ties to even.
fn shortest(x: f64) -> String {
    let text = format!("{x:e}");
    let decimals = split_exponent(&text).0.trim_start_matches('-').len();
    let even = format!("{x:.*e}", decimals.saturating_sub(2));
    // Just above a power of two the nearest text may belong to the float below.
    if even.parse() == Ok(x) {
        even
    } else {
        text
    }
}

/// The mantissa and the exponent of a text that `{:e}` wrote.
fn split_exponent(text: &str) -> (&str, i32) {
    let (mantissa, exponent) = text.split_once('e').expect("`{:e}` writes an exponent");
    (mantissa, exponent.parse().expect("a decimal exponent"))
}

/// C's exponent: a sign and at least two digits.
fn exponent_text(exponent: i32) -> String {
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{sign}{:02}", exponent.unsigned_abs())
}

/// `float(text)` for a `str`: blanks around it, `_` between digits, any Unicode decimal digit,
/// `inf`, `infinity` and `nan` in any case; the `ValueError` for anything else.
pub fn float_from_str(text: &str) -> Result<f64, WorkflowError> {
    let invalid = || {
        value_error(format!(
            "could not convert string to float: {}",
            py_repr_str(text)
        ))
    };
    // `_PyUnicode_TransformDecimalAndSpaceToASCII`
    let ascii: String = text
        .chars()
        .map(|c| match c {
            c if c.is_ascii() => c,
            c if is_space(c) => ' ',
            c if is_decimal(c) => int_of_digits(c.encode_utf8(&mut [0; 4]))
                .ok()
                .and_then(|d| d.chars().next())
                .unwrap_or('?'),
            _ => '?',
        })
        .collect();
    let body = ascii.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    // `_Py_string_to_number_with_underscores`
    let b = body.as_bytes();
    let digit = |i: Option<usize>| i.and_then(|i| b.get(i)).is_some_and(u8::is_ascii_digit);
    if (0..b.len()).any(|i| b[i] == b'_' && !(digit(i.checked_sub(1)) && digit(i.checked_add(1)))) {
        return Err(invalid());
    }
    let plain = body.replace('_', "");
    let unsigned = plain.strip_prefix(['+', '-']).unwrap_or(&plain);
    let word = ["inf", "infinity", "nan"]
        .iter()
        .any(|w| unsigned.eq_ignore_ascii_case(w));
    let numeric = unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && unsigned
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'));
    if !(word || numeric) {
        return Err(invalid());
    }
    plain.parse().map_err(|_| invalid())
}

// ---- format codes ----

/// `f"{x:.{precision}f}"`.
pub fn format_fixed(x: f64, precision: usize) -> String {
    if x.is_finite() {
        format!("{x:.precision$}")
    } else {
        float_repr(x)
    }
}

/// `f"{x:,.{precision}f}"`.
pub fn format_fixed_grouped(x: f64, precision: usize) -> String {
    group_thousands(&format_fixed(x, precision))
}

/// `f"{x:g}"`: six significant digits without trailing zeros.
pub fn format_g(x: f64) -> String {
    if !x.is_finite() {
        return float_repr(x);
    }
    let rounded = format!("{x:.5e}");
    let (mantissa, exponent) = split_exponent(&rounded);
    let trim = |text: &str| match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => text.to_string(),
    };
    if (-4..6).contains(&exponent) {
        trim(&format!("{x:.*}", (5 - exponent) as usize))
    } else {
        format!("{}e{}", trim(mantissa), exponent_text(exponent))
    }
}

/// The `,` option: a comma every three digits of the integer part.
fn group_thousands(text: &str) -> String {
    let start = usize::from(text.starts_with('-'));
    let len = text[start..].bytes().take_while(u8::is_ascii_digit).count();
    let mut out = text[..start].to_string();
    for (i, digit) in text[start..start + len].chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out + &text[start + len..]
}

// ---- round ----

/// `round(x)`: the nearest integer, ties to even, as canonical decimal text.
pub fn round_to_int(x: f64) -> Result<String, WorkflowError> {
    if x.is_nan() {
        return Err(value_error("cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(overflow("cannot convert float infinity to integer"));
    }
    let text = format!("{:.0}", x.round_ties_even());
    Ok(if text == "-0" { "0".into() } else { text })
}

/// `round(x, ndigits)`: the float nearest to the exact value rounded to `ndigits` decimals, ties to
/// even. No caller uses a negative `ndigits`.
pub fn round_ndigits(x: f64, ndigits: usize) -> f64 {
    // No finite float has more than 323 decimals that a rounding could change (CPython's bound).
    if !x.is_finite() || ndigits > 323 {
        return x;
    }
    format!("{x:.ndigits$}")
        .parse()
        .expect("a fixed-point text is a float literal")
}

// ---- int or float ----

/// A Python `int` (canonical decimal text, as in [`Value::Int`]) or `float`.
#[derive(Clone, Debug)]
pub enum Num {
    Int(String),
    Float(f64),
}

impl From<i64> for Num {
    fn from(n: i64) -> Self {
        Num::Int(n.to_string())
    }
}

impl From<f64> for Num {
    fn from(x: f64) -> Self {
        Num::Float(x)
    }
}

impl From<Num> for Value {
    fn from(n: Num) -> Self {
        match n {
            Num::Int(n) => Value::Int(n),
            Num::Float(x) => Value::Float(x),
        }
    }
}

impl Num {
    /// The number of an `int`, `float` or `bool` (`True` is 1, as in Python's arithmetic; many
    /// callers refuse a `bool` before), `None` for another type.
    pub fn from_value(value: &Value) -> Option<Num> {
        match value {
            Value::Bool(b) => Some(Num::from(i64::from(*b))),
            Value::Int(n) => Some(Num::Int(n.clone())),
            Value::Float(x) => Some(Num::Float(*x)),
            _ => None,
        }
    }

    /// `float(n)`, also what a float format code does to an `int`.
    pub fn to_f64(&self) -> Result<f64, WorkflowError> {
        match self {
            Num::Int(n) => int_to_f64(n),
            Num::Float(x) => Ok(*x),
        }
    }

    /// `math.isfinite(n)`; an `OverflowError` for an `int` past the largest float.
    pub fn is_finite(&self) -> Result<bool, WorkflowError> {
        self.to_f64().map(f64::is_finite)
    }

    /// Python's exact comparison: no rounding between `int` and `float`; `None` with a NaN.
    pub fn compare(&self, other: &Num) -> Option<Ordering> {
        match (self, other) {
            (Num::Float(a), Num::Float(b)) => a.partial_cmp(b),
            (Num::Int(a), Num::Int(b)) => Some(parse_int(a).cmp(&parse_int(b))),
            (Num::Int(a), Num::Float(b)) => compare_int_float(a, *b),
            (Num::Float(a), Num::Int(b)) => compare_int_float(b, *a).map(Ordering::reverse),
        }
    }

    /// `self + other`.
    pub fn add(&self, other: &Num) -> Result<Num, WorkflowError> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Ok(Num::Int(add_ints(a, b))),
            _ => Ok(Num::Float(self.to_f64()? + other.to_f64()?)),
        }
    }

    /// `self * other`.
    pub fn mul(&self, other: &Num) -> Result<Num, WorkflowError> {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Ok(Num::Int(mul_ints(a, b))),
            _ => Ok(Num::Float(self.to_f64()? * other.to_f64()?)),
        }
    }

    /// `self / divisor` for a small `int` divisor: a mean, or milliseconds to seconds.
    pub fn div(&self, divisor: u32) -> Result<f64, WorkflowError> {
        if divisor == 0 {
            return Err(WorkflowError::builtin(
                "ZeroDivisionError",
                "division by zero",
            ));
        }
        match self {
            Num::Float(x) => Ok(x / f64::from(divisor)),
            Num::Int(n) => div_int(n, divisor),
        }
    }

    /// `round(self)`.
    pub fn round(&self) -> Result<String, WorkflowError> {
        match self {
            Num::Int(n) => Ok(n.clone()),
            Num::Float(x) => round_to_int(*x),
        }
    }

    /// `round(self, ndigits)`; an `int` stays itself.
    pub fn round_ndigits(&self, ndigits: usize) -> Num {
        match self {
            Num::Int(_) => self.clone(),
            Num::Float(x) => Num::Float(round_ndigits(*x, ndigits)),
        }
    }

    /// `str(self)`.
    pub fn text(&self) -> Result<String, WorkflowError> {
        match self {
            Num::Int(n) => int_text(n).map(str::to_string),
            Num::Float(x) => Ok(float_repr(*x)),
        }
    }

    /// `f"{self:,}"`.
    pub fn format_grouped(&self) -> Result<String, WorkflowError> {
        self.text().map(|text| group_thousands(&text))
    }
}

/// `float_richcompare` with an `int` on the left: compares the exact values.
fn compare_int_float(n: &str, x: f64) -> Option<Ordering> {
    if x.is_nan() {
        return None;
    }
    if x.is_infinite() {
        return Some(if x > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let whole = round_to_int(x.trunc()).expect("a finite float");
    let fraction = 0.0f64.partial_cmp(&x.fract())?;
    Some(parse_int(n).cmp(&parse_int(&whole)).then(fraction))
}

/// `long_true_divide`: the correctly rounded quotient of two integers.
fn div_int(n: &str, divisor: u32) -> Result<f64, WorkflowError> {
    // Long division to 90 decimals, and one digit more if anything is left. A quotient other than
    // zero is at least 2**-32, where every midpoint between two floats ends within 86 decimals: the
    // text lies on the same side of each as the quotient does.
    const DECIMALS: usize = 90;
    let mut quotient = String::with_capacity(n.len() + DECIMALS + 2);
    let mut rest = 0u64;
    let int = parse_int(n);
    if int.neg {
        quotient.push('-');
    }
    for (i, d) in int
        .digits
        .bytes()
        .chain(std::iter::repeat_n(b'0', DECIMALS))
        .enumerate()
    {
        if i == int.digits.len() {
            quotient.push('.');
        }
        rest = rest * 10 + u64::from(d - b'0');
        quotient.push(char::from(b'0' + (rest / u64::from(divisor)) as u8));
        rest %= u64::from(divisor);
    }
    if rest != 0 {
        quotient.push('1');
    }
    let x: f64 = quotient.parse().expect("a decimal is a float literal");
    if x.is_infinite() {
        return Err(overflow("integer division result too large for a float"));
    }
    Ok(x)
}

// ---- sums ----

/// `sum(values)` with CPython 3.14's algorithm: exact while the values are `int`; from the first
/// `float` on a compensated (Neumaier) sum, which also takes each `int` as a float. CPython's fast
/// `int` loop is over once the total leaves 64 bits: after that the additions are plain ones.
pub fn sum<'a>(values: impl IntoIterator<Item = &'a Num>) -> Result<Num, WorkflowError> {
    let mut values = values.into_iter();
    let mut total = 0i64;
    let mut result = loop {
        let Some(value) = values.next() else {
            return Ok(Num::from(total));
        };
        let next = match value {
            Num::Int(n) => n.parse().ok().and_then(|n| total.checked_add(n)),
            Num::Float(_) => None,
        };
        match next {
            Some(next) => total = next,
            None => break Num::from(total).add(value)?,
        }
    };
    if let Num::Float(first) = result {
        let (mut high, mut low) = (first, 0.0f64);
        for value in values {
            let x = value.to_f64()?;
            let t = high + x;
            low += if high.abs() >= x.abs() {
                (high - t) + x
            } else {
                (x - t) + high
            };
            high = t;
        }
        // A low part that is not finite would spoil an infinite total.
        let compensate = low != 0.0 && low.is_finite();
        return Ok(Num::Float(if compensate { high + low } else { high }));
    }
    for value in values {
        result = result.add(value)?;
    }
    Ok(result)
}

/// `statistics.fmean(values)`. Its `StatisticsError` for no values is a `ValueError` here (its base
/// class); the one caller never passes none.
pub fn fmean(values: &[Num]) -> Result<f64, WorkflowError> {
    let total = fsum(values)?;
    if values.is_empty() {
        return Err(value_error("fmean requires at least one data point"));
    }
    Ok(total / values.len() as f64)
}

/// `math.fsum(values)`: the exact sum, correctly rounded (Shewchuk's partials).
fn fsum(values: &[Num]) -> Result<f64, WorkflowError> {
    // Non-overlapping, in increasing magnitude; their exact sum is the sum so far.
    let mut partials: Vec<f64> = Vec::new();
    let (mut special, mut infinities) = (0.0f64, 0.0f64);
    for value in values {
        let given = value.to_f64()?;
        let mut x = given;
        let mut kept = 0;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let high = x + y;
            let low = y - (high - x);
            if low != 0.0 {
                partials[kept] = low;
                kept += 1;
            }
            x = high;
        }
        partials.truncate(kept);
        if x == 0.0 {
            continue;
        }
        if x.is_finite() {
            partials.push(x);
            continue;
        }
        if given.is_finite() {
            return Err(overflow("intermediate overflow in fsum"));
        }
        if given.is_infinite() {
            infinities += given;
        }
        special += given;
        partials.clear();
    }
    if special != 0.0 {
        if infinities.is_nan() {
            return Err(value_error("-inf + inf in fsum"));
        }
        return Ok(special);
    }
    let Some(mut high) = partials.pop() else {
        return Ok(0.0);
    };
    let mut low = 0.0;
    while let Some(y) = partials.pop() {
        let x = high;
        high = x + y;
        low = y - (high - x);
        if low != 0.0 {
            break;
        }
    }
    // Round half to even across the remaining partials.
    if let Some(&next) = partials.last() {
        if (low < 0.0 && next < 0.0) || (low > 0.0 && next > 0.0) {
            let y = low * 2.0;
            let x = high + y;
            if y == x - high {
                high = x;
            }
        }
    }
    Ok(high)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(n: &str) -> Num {
        Num::Int(n.to_string())
    }

    #[test]
    fn repr() {
        for (x, text) in [
            (1e16, "1e+16"),
            (9999999999999998.0, "9999999999999998.0"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (-0.0, "-0.0"),
            (5e-324, "5e-324"),
            (1.5e300, "1.5e+300"),
            (1234567.891, "1234567.891"),
            // Ties between two shortest texts.
            (2f64.powi(-25), "2.9802322387695312e-08"),
            (6195959926113553.0 / 4.0, "1548989981528388.2"),
            (f64::NAN, "nan"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            assert_eq!(float_repr(x), text);
        }
    }

    #[test]
    fn from_str() {
        assert_eq!(float_from_str(" 1_0.5e1\n").unwrap(), 105.0);
        assert_eq!(float_from_str("-INF").unwrap(), f64::NEG_INFINITY);
        assert_eq!(
            float_from_str("1__0").unwrap_err().message(),
            "could not convert string to float: '1__0'"
        );
    }

    #[test]
    fn formats() {
        assert_eq!(format_g(600.0), "600");
        assert_eq!(format_g(1234567.0), "1.23457e+06");
        assert_eq!(format_g(0.00001234), "1.234e-05");
        assert_eq!(format_fixed(2.5, 0), "2");
        assert_eq!(format_fixed(f64::NAN, 2), "nan");
        assert_eq!(format_fixed_grouped(-1234567.891, 2), "-1,234,567.89");
        assert_eq!(int("-1234567").format_grouped().unwrap(), "-1,234,567");
        assert_eq!(Num::Float(1234.5).format_grouped().unwrap(), "1,234.5");
        assert!(int_text(&"1".repeat(4301)).is_err());
    }

    #[test]
    fn rounding() {
        assert_eq!(round_to_int(2.5).unwrap(), "2");
        assert_eq!(round_to_int(-0.5).unwrap(), "0");
        assert_eq!(round_to_int(1e22).unwrap(), "10000000000000000000000");
        assert_eq!(round_to_int(f64::NAN).unwrap_err().class(), "ValueError");
        assert_eq!(round_ndigits(2.675, 2), 2.67);
        assert_eq!(round_ndigits(0.125, 2), 0.12);
        assert_eq!(int("7").round().unwrap(), "7");
        assert!(matches!(int("7").round_ndigits(3), Num::Int(n) if n == "7"));
        assert!(matches!(Num::from(0.1234).round_ndigits(3), Num::Float(x) if x == 0.123));
    }

    #[test]
    fn arithmetic() {
        let text = |n: Result<Num, WorkflowError>| n.unwrap().text().unwrap();
        assert_eq!(text(int("-100").add(&int("1"))), "-99");
        assert_eq!(text(int("999").add(&int("1"))), "1000");
        assert_eq!(text(int("5").add(&int("-5"))), "0");
        assert_eq!(text(int("-99").mul(&int("99"))), "-9801");
        assert_eq!(text(int("3").mul(&Num::from(0.1))), "0.30000000000000004");
        assert_eq!(int("1320499").div(1000).unwrap(), 1320.499);
        assert_eq!(
            Num::from(1.0).div(0).unwrap_err().class(),
            "ZeroDivisionError"
        );
        let huge = int(&format!("1{}", "0".repeat(400)));
        assert_eq!(huge.to_f64().unwrap_err().class(), "OverflowError");
        assert!(huge.is_finite().is_err());
        assert!(!Num::from(f64::NAN).is_finite().unwrap());
    }

    #[test]
    fn comparison_is_exact() {
        let two53 = Num::from(9007199254740992.0);
        assert_eq!(
            int("9007199254740993").compare(&two53),
            Some(Ordering::Greater)
        );
        assert_eq!(
            two53.compare(&int("9007199254740992")),
            Some(Ordering::Equal)
        );
        assert_eq!(int("0").compare(&Num::from(-0.5)), Some(Ordering::Greater));
        assert_eq!(int("0").compare(&Num::from(f64::NAN)), None);
    }

    #[test]
    fn sums() {
        let tenths = vec![Num::from(0.1); 10];
        assert!(matches!(sum(&tenths).unwrap(), Num::Float(x) if x == 1.0));
        assert!(matches!(sum(&[]).unwrap(), Num::Int(n) if n == "0"));
        assert_eq!(fmean(&tenths).unwrap(), 0.1);
        assert_eq!(
            fmean(&[]).unwrap_err().message(),
            "fmean requires at least one data point"
        );
    }
}
