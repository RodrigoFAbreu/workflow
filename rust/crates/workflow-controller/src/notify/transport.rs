//! One request to the server, and what came of it under the names that Python logs.
//!
//! Python's client raises: an `OSError` means that the server was not reached and may be tried
//! again, any other exception ends the event. Which one it is depends on checks that Python makes
//! in the middle of a request, so [`refused`] repeats them, in their order, before the shared client
//! sees the request. What the client cannot tell apart is listed in
//! `rust/parity/components/controller/defects/c11.toml`.

use std::fmt;
use std::net::Ipv6Addr;
use std::time::Duration;

use workflow_core::pyfmt::conv::py_int_from_str;
use workflow_core::pyfmt::os::oserror_class;
use workflow_core::pyfmt::py_strip;
use workflow_platform::https::{
    Client, Error, ErrorKind, Options, RedirectRules, Request, TlsProblem,
};

/// A request that is ready to be sent.
#[derive(Clone)]
pub struct Outgoing {
    pub url: String,
    /// The API key, for the `Authorization` header only.
    pub key: String,
    pub idempotency_key: String,
    pub body: Vec<u8>,
    pub timeout: Duration,
}

impl fmt::Debug for Outgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outgoing")
            .field("url", &super::redact_url(&self.url))
            .field("idempotency_key", &self.idempotency_key)
            .field("body_len", &self.body.len())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// What came of one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// The server answered with this status, and the whole body of a 2xx answer was read.
    Answered(u16),
    /// Python's `OSError`: no complete answer.
    Unreachable {
        /// The name of the reason's class.
        reason: &'static str,
        /// The status, when only the body did not arrive.
        status: Option<u16>,
    },
    /// Any other Python exception, by the name of its class: the event is not tried again.
    Raised(&'static str),
}

/// Sends one request. A test gives its own.
pub type Transport = dyn Fn(&Outgoing) -> Attempt + Send + Sync;

/// The real transport. It follows no redirect: the request, with the key, goes to the configured
/// server only, and a 3xx is the answer. Proxies and certificates come from the environment of the
/// process, as it is now.
pub fn https_transport() -> Box<Transport> {
    let client = Client::new(std::env::vars_os());
    Box::new(move |outgoing| match refused(outgoing) {
        Some(attempt) => attempt,
        None => send(&client, outgoing),
    })
}

fn unreachable(reason: &'static str) -> Attempt {
    Attempt::Unreachable {
        reason,
        status: None,
    }
}

/// The URL as `urllib.request.Request` cleans it.
fn cleaned(url: &str) -> &str {
    let url = py_strip(url);
    let url = url.strip_prefix("URL:").map_or(url, py_strip);
    url.rsplit_once('#').map_or(url, |(url, _)| url)
}

/// What Python raises for a request before it opens a connection.
fn refused(outgoing: &Outgoing) -> Option<Attempt> {
    let invalid_url = Some(Attempt::Raised("InvalidURL"));
    let url = cleaned(&outgoing.url);
    let colon = url.find([':', '/']).unwrap_or(0);
    if colon == 0 || !url[colon..].starts_with(':') {
        return Some(Attempt::Raised("ValueError"));
    }
    let (scheme, rest) = (url[..colon].to_lowercase(), &url[colon + 1..]);
    let after = rest.strip_prefix("//").unwrap_or_default();
    let (host, path) = after.split_at(after.find(['/', '?', '#']).unwrap_or(after.len()));
    if !brackets_match(host) {
        return Some(Attempt::Raised("ValueError"));
    }
    if (scheme != "http" && scheme != "https") || host.is_empty() {
        return Some(unreachable("str"));
    }
    let name = match host.rfind(':') {
        Some(at) if host.rfind(']').is_none_or(|end| at > end) => {
            let port = &host[at + 1..];
            if !port.is_empty() && py_int_from_str(port).is_err() {
                return invalid_url;
            }
            &host[..at]
        }
        _ => host,
    };
    let forbidden = |c: char| c <= ' ' || c == '\x7f';
    if name.contains(forbidden) || path.contains(forbidden) {
        return invalid_url;
    }
    let latin1 = |text: &str| text.chars().all(|c| u32::from(c) < 256);
    // Python sends a key in Latin-1; the client can send only ASCII.
    if !path.is_ascii() || !latin1(host) || !outgoing.key.is_ascii() {
        return Some(Attempt::Raised("UnicodeEncodeError"));
    }
    if outgoing.key.contains(char::is_control) {
        return Some(Attempt::Raised("ValueError"));
    }
    None
}

/// The brackets of an authority, as `urllib.parse.urlsplit` checks them.
fn brackets_match(authority: &str) -> bool {
    if !authority.contains(['[', ']']) {
        return true;
    }
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    host.strip_prefix('[')
        .and_then(|host| host.split_once(']'))
        .is_some_and(|(address, port)| {
            (port.is_empty() || port.starts_with(':')) && address.parse::<Ipv6Addr>().is_ok()
        })
}

fn send(client: &Client, outgoing: &Outgoing) -> Attempt {
    let request = Request::post(cleaned(&outgoing.url), outgoing.body.clone())
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {}", outgoing.key))
        .header("Idempotency-Key", outgoing.idempotency_key.clone());
    let options = Options::new(outgoing.timeout, u64::MAX).redirects(RedirectRules::none());
    let mut response = match client.send(&request, &options) {
        Ok(response) => response,
        Err(e) => return failed(&e, None, false),
    };
    let status = response.status();
    if !response.is_success() {
        return Attempt::Answered(status);
    }
    let headers = response.headers();
    let framed =
        headers.get("content-length").is_some() || headers.get("transfer-encoding").is_some();
    let mut buffer = [0; 1 << 13];
    loop {
        match response.body_mut().read_some(&mut buffer) {
            Ok(0) => return Attempt::Answered(status),
            Ok(_) => {}
            Err(e) => return failed(&e, Some(status), framed),
        }
    }
}

/// The exception that Python raises where the client gives `error`. `status` is that of an answer
/// whose body failed; `framed` says that this body announced where it ends.
fn failed(error: &Error, status: Option<u16>, framed: bool) -> Attempt {
    let reason = match error.kind() {
        // Python looks up a name that the client does not accept, and finds nothing.
        ErrorKind::Dns | ErrorKind::InvalidInput => "gaierror",
        ErrorKind::Timeout | ErrorKind::Deadline => "TimeoutError",
        ErrorKind::Proxy => "OSError",
        ErrorKind::CertificateStore => "SSLCertVerificationError",
        ErrorKind::Tls => match error.tls() {
            None | Some(TlsProblem::Handshake) => "SSLError",
            Some(_) => "SSLCertVerificationError",
        },
        ErrorKind::ShortBody if error.is_reset() => "ConnectionResetError",
        ErrorKind::ShortBody => {
            return match status {
                // A TLS connection without the closing message, which Python takes for the end.
                Some(status) if !framed => Attempt::Answered(status),
                _ => Attempt::Raised("IncompleteRead"),
            };
        }
        ErrorKind::Protocol if status.is_some() => return Attempt::Raised("IncompleteRead"),
        ErrorKind::Protocol => return Attempt::Raised("BadStatusLine"),
        _ => match error.os_error() {
            Some(errno) => oserror_class(errno),
            None => "RemoteDisconnected",
        },
    };
    Attempt::Unreachable { reason, status }
}
