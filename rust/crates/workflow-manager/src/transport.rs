//! `source.py`'s transfers from a URL: `_http_read`, `_http_fetch`, `_RedirectHandler` and the URL
//! half of `ReleaseSource.fetch`, over `workflow_platform::https`.
//!
//! The rules for what is asked, and from where, are the Manager's own: [`check_url`] judges the
//! URL and every redirect before a request goes out, also behind a proxy. The failures are those
//! of `urllib`, with its text where the client gives the facts for it.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind as IoErrorKind, Read};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::{os, py_repr_str, py_strip};
use workflow_platform::https::{
    self, Body, Client, Error, ErrorKind, Options, RedirectProblem, RedirectRefusal, RedirectRules,
    Request,
};
use workflow_platform::process::{self, Interrupted, Interrupts};

use crate::compatibility::keyboard_interrupt;
use crate::source::{
    check_url, copy_capped, expired, read_capped, unavailable, Deadline, ReleaseUnavailableError,
    Result, SourceError, Transport, FETCH_TIMEOUT_SECONDS, MAX_ASSET_BYTES, MAX_REDIRECTS,
};
use crate::url::{unquoted_path, urlsplit};

/// The transport of the product.
pub struct UrlTransport<'i> {
    client: Client,
    /// Where a Ctrl-C ends a request.
    interrupts: Option<&'i Interrupts>,
    /// The bound of one operation when there is no deadline.
    pub(crate) timeout: Duration,
}

impl<'i> UrlTransport<'i> {
    /// The same transport, whose requests a Ctrl-C ends.
    pub fn interrupted_by(mut self, interrupts: &'i Interrupts) -> Self {
        self.interrupts = Some(interrupts);
        self
    }

    /// `env` is where proxies and the certificate store are named, normally
    /// `std::env::vars_os()`. Nothing in it can turn the check of a certificate off.
    pub fn new(env: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        UrlTransport {
            client: Client::new(env),
            interrupts: None,
            timeout: Duration::from_secs(FETCH_TIMEOUT_SECONDS),
        }
    }

    /// Opens `url` and gives its bytes to `take`, which refuses more than `cap` of them.
    fn transfer<T>(
        &self,
        url: &str,
        cap: usize,
        deadline: Option<&Deadline>,
        accept: Option<&str>,
        take: impl FnOnce(&mut dyn Read) -> Result<T>,
    ) -> Result<T> {
        let timeout = match deadline {
            Some(deadline) => deadline.timeout()?,
            None => self.timeout,
        };
        check_url(url)?;
        let (location, url) = (url, py_strip(url));
        if urlsplit(url)?.scheme == "file" {
            return take(&mut open_file_url(url)?);
        }
        let mut options = Options::new(timeout, cap as u64).redirects(redirect_rules());
        if let Some(deadline) = deadline {
            options = options.deadline(deadline.end());
        }
        let switch = https::Interrupt::new();
        let turn = switch.clone();
        let waker = self
            .interrupts
            .map(|interrupts| interrupts.on_interrupt(move || turn.interrupt()));
        let _waker = waker.transpose().map_err(|error| match error {
            process::Error::Os(e) => os::oserror(&e, None, None),
            // The one other failure is the Ctrl-C itself.
            _ => keyboard_interrupt(Interrupted),
        })?;
        options = options.interrupt(switch.clone());
        // A request that ended first counts; the next check sees the Ctrl-C.
        let ended = |error| match switch.is_interrupted() {
            true => keyboard_interrupt(Interrupted).into(),
            false => error,
        };
        let mut request = Request::get(url);
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        let sent = self.client.send(&request, &options);
        let response = sent.map_err(|error| ended(failure(&error, url)))?;
        if !response.is_success() {
            let reason = response.standard_reason().unwrap_or_default();
            return Err(http_error(response.status(), reason));
        }
        let header = |name| response.headers().get(name);
        let chunked = header("transfer-encoding")
            .is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"));
        // Python takes the end of the connection for the end of the body, whatever Content-Length
        // says; the digests that every asset is checked against show it. It does notice a reset.
        let short = chunked.then(|| {
            WorkflowError::stdlib("IncompleteRead", "IncompleteRead(0 bytes read)").into()
        });
        let mut stream = Stream {
            url,
            too_large: format!("{location} is larger than {cap} bytes"),
            short,
            body: response.into_body(),
            failed: None,
        };
        let taken = take(&mut stream);
        match stream.failed {
            Some(error) => Err(ended(error)),
            None => taken.map_err(ended),
        }
    }
}

impl Transport for UrlTransport<'_> {
    fn read(
        &self,
        url: &str,
        cap: usize,
        deadline: Option<&Deadline>,
        accept: Option<&str>,
    ) -> Result<Vec<u8>> {
        let read = self.transfer(url, cap, deadline, accept, |stream| {
            read_capped(stream, cap, url, deadline)
        });
        read.map_err(|error| {
            if !error.is_a("OSError") && !error.is_a("ValueError") {
                return error;
            }
            if deadline.is_some_and(|deadline| deadline.remaining().is_zero()) {
                return expired();
            }
            SourceError::Unavailable(ReleaseUnavailableError {
                message: format!("cannot fetch {url}: {error}"),
                kind: Some("fetch-url"),
                version: None,
                source: Some(url.to_owned()),
            })
        })
    }

    fn copy(&self, url: &str, dest: &Path) -> Result<()> {
        self.transfer(url, MAX_ASSET_BYTES, None, None, |stream| {
            copy_capped(stream, dest, url)
        })
    }
}

/// The body of an answer, as `http.client` reads it in parts.
struct Stream<'a> {
    url: &'a str,
    too_large: String,
    body: Body,
    /// What the end of the connection before the end of the body is, if not simply its end or a
    /// reset.
    short: Option<SourceError>,
    failed: Option<SourceError>,
}

impl Read for Stream<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let error = match self.body.read_some(buffer) {
            Ok(count) => return Ok(count),
            Err(error) => error,
        };
        self.failed = match error.kind() {
            ErrorKind::ShortBody if !error.is_reset() => self.short.clone(),
            ErrorKind::TooLarge => {
                Some(unavailable(self.too_large.clone(), Some("source-response")))
            }
            _ => Some(failure(&error, self.url)),
        };
        match self.failed {
            Some(_) => Err(error.into()),
            None => Ok(0),
        }
    }
}

// ----------------------------------------------------------------- redirects

/// `_RedirectHandler`: at most [`MAX_REDIRECTS`], to any host, never to a weaker scheme.
fn redirect_rules() -> RedirectRules {
    RedirectRules::urllib()
        .max_targets(MAX_REDIRECTS)
        .check(|step| {
            check_redirect(step.from.as_str(), step.to.as_str())
                .map_err(|_| RedirectProblem::Policy)
        })
}

fn check_redirect(from: &str, to: &str) -> Result<()> {
    if urlsplit(from)?.scheme == "https" && urlsplit(to)?.scheme != "https" {
        let message = format!("refusing redirect from {from} to {to}: it drops https");
        return Err(unavailable(message, Some("source-response")));
    }
    check_url(to)
}

fn refused_redirect(error: &Error, refusal: &RedirectRefusal) -> SourceError {
    let (from, to) = (refusal.from_url(), refusal.to_url());
    let status = error.status().unwrap_or_default();
    let reason = match status {
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        _ => "Permanent Redirect",
    };
    match refusal.problem() {
        RedirectProblem::Limit => {
            let explained = format!(
                "The HTTP server returned a redirect error that would lead to an infinite loop.\n\
                 The last 30x error message was:\n{reason}"
            );
            http_error(status, &explained)
        }
        // `ftp` is one that `urllib` would follow: the Manager's own rule refuses it.
        RedirectProblem::Scheme if !to.to_ascii_lowercase().starts_with("ftp:") => {
            let explained = format!("{reason} - Redirection to url '{to}' is not allowed");
            http_error(status, &explained)
        }
        _ => match check_redirect(from, to) {
            Err(error) => error,
            Ok(()) => refused_url(to, error),
        },
    }
}

// ------------------------------------------------------------------ failures

/// An `OSError`; its subclasses `URLError` and `HTTPError` show only in the text.
fn os_error(message: String) -> SourceError {
    WorkflowError::builtin("OSError", message).into()
}

/// `HTTPError`
fn http_error(status: u16, reason: &str) -> SourceError {
    os_error(format!("HTTP Error {status}: {reason}"))
}

/// `URLError`: a failure before the request was sent.
fn url_error(reason: &str) -> SourceError {
    os_error(format!("<urlopen error {reason}>"))
}

/// The client's own words, without the URL that they end with.
fn detail(error: &Error) -> String {
    let text = error.to_string();
    let words = text
        .rsplit_once(" (http")
        .map(|(words, _)| words.to_owned());
    words.unwrap_or(text)
}

/// What Python raises where the client gives `error`. `http.client`'s own exceptions are neither
/// an `OSError` nor a `ValueError`, so nothing of the Manager catches them.
fn failure(error: &Error, url: &str) -> SourceError {
    if let Some(refusal) = error.redirect() {
        return refused_redirect(error, refusal);
    }
    match (error.kind(), error.status(), error.os_error()) {
        (ErrorKind::Deadline, ..) => expired(),
        (ErrorKind::InvalidInput, ..) => refused_url(url, error),
        (ErrorKind::Timeout, ..) if error.is_after_sending() => os_error("timed out".to_owned()),
        (ErrorKind::Timeout, ..) => url_error("timed out"),
        (ErrorKind::Protocol, ..) => WorkflowError::stdlib("BadStatusLine", detail(error)).into(),
        (ErrorKind::Proxy, Some(status), _) => {
            url_error(&format!("Tunnel connection failed: {status}"))
        }
        (ErrorKind::Connection | ErrorKind::ShortBody, _, Some(number)) => {
            let raised = os::oserror(&os::errno_error(number), None, None);
            if error.is_after_sending() {
                raised.into()
            } else {
                url_error(raised.message())
            }
        }
        (ErrorKind::Connection, ..) if error.io_kind() == Some(IoErrorKind::UnexpectedEof) => {
            os_error("Remote end closed connection without response".to_owned())
        }
        _ => url_error(&detail(error)),
    }
}

/// What Python raises for a URL that the client refuses to ask, before it connects.
fn refused_url(url: &str, error: &Error) -> SourceError {
    let invalid = |message| WorkflowError::stdlib("InvalidURL", message).into();
    let control = |text: &str| {
        let found = text.chars().find(|c| *c <= ' ' || *c == '\x7f')?;
        let (text, found) = (py_repr_str(text), py_repr_str(&found.to_string()));
        let message =
            format!("URL can't contain control characters. {text} (found at least {found})");
        Some(invalid(message))
    };
    let url = url.split('#').next().unwrap_or_default();
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    let (host, target) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let target = format!("{}{target}", if target.starts_with('?') { "/" } else { "" });
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => (name, port),
        _ => (host, ""),
    };
    if host.is_empty() {
        return url_error("no host given");
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return invalid(format!("nonnumeric port: '{port}'"));
    }
    if let Some(error) = control(name).or_else(|| control(&target)) {
        return error;
    }
    match not_ascii(&format!("GET {target}")) {
        Some(message) => WorkflowError::builtin("UnicodeEncodeError", message).into(),
        None => url_error(&detail(error)),
    }
}

/// The `UnicodeEncodeError` of `text.encode("ascii")`.
fn not_ascii(text: &str) -> Option<String> {
    let start = text.chars().position(|c| !c.is_ascii())?;
    let odd: Vec<char> = text
        .chars()
        .skip(start)
        .take_while(|c| !c.is_ascii())
        .collect();
    let what = match odd[..] {
        [c] => {
            let shown = match c as u32 {
                code @ ..=0xff => format!("\\x{code:02x}"),
                code @ ..=0xffff => format!("\\u{code:04x}"),
                code => format!("\\U{code:08x}"),
            };
            format!("character '{shown}' in position {start}")
        }
        _ => format!("characters in position {start}-{}", start + odd.len() - 1),
    };
    Some(format!(
        "'ascii' codec can't encode {what}: ordinal not in range(128)"
    ))
}

// --------------------------------------------------------------------- files

/// `FileHandler.open_local_file`
fn open_file_url(url: &str) -> Result<File> {
    let parts = urlsplit(url)?;
    if !is_this_machine(&parts.netloc) {
        return Err(url_error("file:// scheme is supported only on localhost"));
    }
    let path = unquoted_path(&parts.path);
    refuse_nul_path(&path, Some("stat"))?;
    let opened = File::open(&path).and_then(|file| match file.metadata()?.is_dir() {
        true => Err(os::errno_error(21)),
        false => Ok(file),
    });
    opened.map_err(|error| {
        url_error(&match path.to_str() {
            // As it was given: a doubled slash stays.
            Some(shown) => {
                let text = os::oserror_text(&error, None, None);
                format!("{text}: {}", py_repr_str(shown))
            }
            None => os::oserror_text(&error, Some(&path), None),
        })
    })
}

/// `_is_local_authority`. Its name lookups have no time limit, as in Python.
fn is_this_machine(authority: &str) -> bool {
    if authority.is_empty() || authority == "localhost" {
        return true;
    }
    let hostname = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let hostname = hostname.trim_end();
    let addresses = |name: &str| -> Vec<SocketAddr> {
        let found = (name, 0).to_socket_addrs().into_iter().flatten();
        found.filter(SocketAddr::is_ipv4).collect()
    };
    authority == hostname
        || addresses(authority).first().is_some_and(|address| {
            addresses("localhost").contains(address) || addresses(hostname).contains(address)
        })
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
