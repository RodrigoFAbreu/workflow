//! The one error type of the module. It never carries a header value, a URL's user info
//! or a URL's query string in its `Debug` or `Display` text.

use std::fmt;
use std::io;

use super::url::redact;

/// What went wrong, as far as a caller may have to tell it apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The request itself is not acceptable (URL, header or option). Nothing was sent.
    InvalidInput,
    /// The system certificate store gave no usable certificate. Nothing was sent.
    CertificateStore,
    /// The host name could not be resolved.
    Dns,
    /// The connection failed, or the server closed it without a complete response head.
    Connection,
    /// The proxy setting is unusable, or the proxy refused the tunnel
    /// ([`Error::status`] then holds the proxy's answer).
    Proxy,
    /// The TLS handshake failed ([`Error::tls`] says more).
    Tls,
    /// One operation took longer than the per-operation timeout.
    Timeout,
    /// The whole-request deadline passed.
    Deadline,
    /// Another thread called [`super::Interrupt::interrupt`].
    Interrupted,
    /// A redirect was not followed for a reason of policy ([`Error::redirect`] says more).
    RedirectRefused,
    /// The server's bytes are not acceptable HTTP/1.1.
    Protocol,
    /// The body ended before its announced end. [`Error::is_reset`] tells a reset from any other
    /// end of the connection.
    ShortBody,
    /// The body is larger than the caller's cap.
    TooLarge,
}

/// The part of a TLS failure a caller may want to name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TlsProblem {
    UnknownIssuer,
    Expired,
    NotYetValid,
    WrongHostName,
    /// Any other reason to reject the server's certificate.
    BadCertificate,
    /// The handshake failed for another reason than the certificate.
    Handshake,
}

/// Why a redirect was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RedirectProblem {
    /// Too many redirects in all, or too many to one URL.
    Limit,
    /// The target's scheme is not `http` or `https`.
    Scheme,
    /// The target is not a URL this module accepts.
    InvalidTarget,
    /// [`super::RedirectRules::never_weaker`]: from `https` to something else.
    DropsHttps,
    /// [`super::RedirectRules::never_weaker`]: `http` to a host that is not loopback.
    PlainHttp,
    /// The caller's own check refused it.
    Policy,
}

/// A refused redirect. The accessors return the URLs in full, for a caller that must
/// reproduce a message; `Debug` shows them without user info and query.
#[derive(Clone, PartialEq, Eq)]
pub struct RedirectRefusal {
    pub(super) problem: RedirectProblem,
    pub(super) from: String,
    pub(super) to: String,
}

impl RedirectRefusal {
    pub fn problem(&self) -> &RedirectProblem {
        &self.problem
    }
    /// The URL that answered with the redirect, in full.
    pub fn from_url(&self) -> &str {
        &self.from
    }
    /// The target, in full: resolved when that was possible, else as the server sent it.
    pub fn to_url(&self) -> &str {
        &self.to
    }
}

impl fmt::Debug for RedirectRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedirectRefusal")
            .field("problem", &self.problem)
            .field("from", &redact(&self.from))
            .field("to", &redact(&self.to))
            .finish()
    }
}

/// A failed request or a failed read of a body.
#[derive(Clone)]
pub struct Error(Box<Inner>);

#[derive(Clone)]
struct Inner {
    kind: ErrorKind,
    detail: String,
    /// Already redacted.
    url: Option<String>,
    status: Option<u16>,
    io: Option<(io::ErrorKind, Option<i32>)>,
    after_sending: bool,
    tls: Option<TlsProblem>,
    redirect: Option<RedirectRefusal>,
}

impl Error {
    /// `detail` must be free of secrets: it is printed.
    pub(super) fn new(kind: ErrorKind, detail: impl Into<String>) -> Error {
        Error(Box::new(Inner {
            kind,
            detail: detail.into(),
            url: None,
            status: None,
            io: None,
            after_sending: false,
            tls: None,
            redirect: None,
        }))
    }

    pub(super) fn input(detail: impl Into<String>) -> Error {
        Error::new(ErrorKind::InvalidInput, detail)
    }

    pub(super) fn from_os(kind: ErrorKind, detail: &str, e: &io::Error) -> Error {
        // Only the operating system's own text is copied: any other text could hold data.
        let text = match e.raw_os_error() {
            Some(_) => format!("{detail}: {e}"),
            None => format!("{detail}: {}", e.kind()),
        };
        let mut out = Error::new(kind, text);
        out.0.io = Some((e.kind(), e.raw_os_error()));
        out
    }

    pub(super) fn from_tls(problem: TlsProblem, detail: &str) -> Error {
        let mut out = Error::new(ErrorKind::Tls, detail);
        out.0.tls = Some(problem);
        out
    }

    pub(super) fn refused(refusal: RedirectRefusal, status: u16) -> Error {
        let why = match refusal.problem {
            RedirectProblem::Limit => "too many redirects",
            RedirectProblem::Scheme => "the target's scheme is not http or https",
            RedirectProblem::InvalidTarget => "the target is not an acceptable URL",
            RedirectProblem::DropsHttps => "it drops https",
            RedirectProblem::PlainHttp => "the target is http on a host that is not loopback",
            RedirectProblem::Policy => "the caller's rule refuses the target",
        };
        let mut out = Error::new(
            ErrorKind::RedirectRefused,
            format!("refused a redirect to {}: {why}", redact(&refusal.to)),
        );
        out.0.redirect = Some(refusal);
        out.with_status(status)
    }

    pub(super) fn with_status(mut self, status: u16) -> Error {
        self.0.status = Some(status);
        self
    }

    pub(super) fn after_sending(mut self) -> Error {
        self.0.after_sending = true;
        self
    }

    /// Name the request. The first name stays.
    pub(super) fn at(mut self, redacted_url: &str) -> Error {
        self.0.url.get_or_insert_with(|| redacted_url.to_string());
        self
    }

    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The status of the refused redirect, or the proxy's answer to `CONNECT`.
    /// A server's own error status is a [`super::Response`], never an error.
    pub fn status(&self) -> Option<u16> {
        self.0.status
    }

    /// The I/O error kind behind the failure, such as `ConnectionRefused`.
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        self.0.io.map(|(kind, _)| kind)
    }

    /// The operating system's error number behind the failure.
    pub fn os_error(&self) -> Option<i32> {
        self.0.io.and_then(|(_, code)| code)
    }

    /// Whether the other side reset the connection, at any point.
    pub fn is_reset(&self) -> bool {
        self.io_kind() == Some(io::ErrorKind::ConnectionReset)
    }

    /// Whether the connection failed only after the request was sent. `urllib` wraps an error
    /// before that in a `URLError`, and raises one after it as it is.
    pub fn is_after_sending(&self) -> bool {
        self.0.after_sending
    }

    pub fn tls(&self) -> Option<TlsProblem> {
        self.0.tls
    }

    pub fn redirect(&self) -> Option<&RedirectRefusal> {
        self.0.redirect.as_ref()
    }

    /// The error inside an [`io::Error`] that a [`super::Body`] returned as an [`io::Read`].
    pub fn from_io(e: &io::Error) -> Option<&Error> {
        e.get_ref()?.downcast_ref()
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        io::Error::other(e)
    }
}

impl std::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0.url {
            Some(url) => write!(f, "{} ({url})", self.0.detail),
            None => f.write_str(&self.0.detail),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Error");
        out.field("kind", &self.0.kind)
            .field("detail", &self.0.detail);
        if let Some(url) = &self.0.url {
            out.field("url", url);
        }
        if let Some(status) = self.0.status {
            out.field("status", &status);
        }
        if let Some(refusal) = &self.0.redirect {
            out.field("redirect", refusal);
        }
        out.finish()
    }
}
