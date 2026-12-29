//! What `source.py` needs of `urllib.parse.urlsplit` and `ipaddress`.

use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{py_lower, py_repr_str};

/// The characters whose NFKC form holds one of `/?#@:`, below the full-width ones.
const HIDDEN_DELIMITERS: &str = "\u{2047}\u{2048}\u{2049}\u{2100}\u{2101}\u{2105}\u{2106}\u{2a74}\
     \u{fe13}\u{fe16}\u{fe55}\u{fe56}\u{fe5f}\u{fe6b}\u{ff03}\u{ff0f}\u{ff1a}\u{ff1f}\u{ff20}";

/// The parts of `urlsplit(url)` that decide whether a URL may be used, and which file it is.
pub(crate) struct UrlParts {
    pub(crate) scheme: String,
    pub(crate) hostname: Option<String>,
    pub(crate) netloc: String,
    pub(crate) path: String,
}

pub(crate) fn urlsplit(url: &str) -> Result<UrlParts, WorkflowError> {
    let url = url.trim_start_matches(|c| c <= ' ');
    let url = url.replace(['\t', '\r', '\n'], "");
    let in_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    let (scheme, rest) = match url.split_once(':') {
        Some((scheme, rest))
            if scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme.chars().all(in_scheme) =>
        {
            (scheme.to_ascii_lowercase(), rest)
        }
        _ => (String::new(), url.as_str()),
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (netloc, path) = match rest.strip_prefix("//") {
        Some(rest) => rest.split_at(before(rest, '/').len()),
        None => ("", rest),
    };
    check_brackets(netloc)?;
    if netloc.contains(|c| HIDDEN_DELIMITERS.contains(c)) {
        return Err(value_error(format!(
            "netloc '{netloc}' contains invalid characters under NFKC normalization"
        )));
    }
    Ok(UrlParts {
        scheme,
        hostname: hostname(netloc),
        netloc: netloc.to_owned(),
        path: path.to_owned(),
    })
}

fn value_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("ValueError", message)
}

/// `netloc` without the user information.
pub(crate) fn host_and_port(netloc: &str) -> &str {
    netloc.rsplit_once('@').map_or(netloc, |(_, host)| host)
}

/// The text before `separator`, or all of it.
fn before(text: &str, separator: char) -> &str {
    text.split(separator).next().unwrap_or_default()
}

fn check_brackets(netloc: &str) -> Result<(), WorkflowError> {
    let invalid = || Err(value_error("Invalid IPv6 URL"));
    match (netloc.contains('['), netloc.contains(']')) {
        (false, false) => return Ok(()),
        (true, true) => {}
        _ => return invalid(),
    }
    let host = match host_and_port(netloc).split_once('[') {
        Some(("", bracketed)) => {
            let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return invalid();
            }
            host
        }
        Some(_) => return invalid(),
        None => before(host_and_port(netloc), ':'),
    };
    if let Some(future) = host.strip_prefix(['v', 'V']) {
        let valid = future.split_once('.').is_some_and(|(version, address)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_hexdigit())
                && !address.is_empty()
        });
        return match valid {
            true => Ok(()),
            false => Err(value_error("IPvFuture address is invalid")),
        };
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Err(value_error("An IPv4 address cannot be in brackets"));
    }
    match ipv6_address(host) {
        Some(_) => Ok(()),
        None => Err(value_error(format!(
            "{} does not appear to be an IPv4 or IPv6 address",
            py_repr_str(host)
        ))),
    }
}

/// `SplitResult.hostname`: in lower case, a scope aside.
fn hostname(netloc: &str) -> Option<String> {
    let host = host_and_port(netloc);
    let host = match host.split_once('[') {
        Some((_, bracketed)) => before(bracketed, ']'),
        None => before(host, ':'),
    };
    let (name, scope) = host.split_at(before(host, '%').len());
    (!host.is_empty()).then(|| py_lower(name) + scope)
}

/// `IPv6Address(text)`, without its scope.
fn ipv6_address(text: &str) -> Option<Ipv6Addr> {
    let address = match text.split_once('%') {
        Some((_, scope)) if scope.is_empty() || scope.contains('%') => return None,
        Some((address, _)) => address,
        None => text,
    };
    address.parse().ok()
}

/// `localhost` or a loopback address; a name is never looked up.
pub(crate) fn is_loopback(host: Option<&str>) -> bool {
    let Some(host) = host.filter(|host| !host.is_empty()) else {
        return false;
    };
    if py_lower(host) == "localhost" {
        return true;
    }
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return address.is_loopback();
    }
    ipv6_address(host).is_some_and(|address| match address.to_ipv4_mapped() {
        Some(mapped) => mapped.is_loopback(),
        None => address.is_loopback(),
    })
}

/// `urllib.parse.quote(text)`
pub(crate) fn quote(text: &str) -> String {
    let byte = |b: u8| match b {
        b'/' | b'_' | b'.' | b'-' | b'~' => char::from(b).to_string(),
        b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
        b => format!("%{b:02X}"),
    };
    text.bytes().map(byte).collect()
}

/// `unquote(text, errors="surrogateescape")` as the bytes of a path: an escape that is not one
/// stays as it is.
pub(crate) fn unquoted_path(text: &str) -> PathBuf {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    let digit = |b: u8| char::from(b).to_digit(16);
    while let [first, tail @ ..] = rest {
        let escaped = match tail {
            [high, low, ..] if *first == b'%' => digit(*high).zip(digit(*low)),
            _ => None,
        };
        bytes.push(escaped.map_or(*first, |(high, low)| (high * 16 + low) as u8));
        rest = if escaped.is_some() { &tail[2..] } else { tail };
    }
    OsString::from_vec(bytes).into()
}
