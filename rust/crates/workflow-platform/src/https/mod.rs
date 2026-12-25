//! HTTP and HTTPS requests for the ports of the Workflow Manager and the Workflow Controller.
//!
//! The rules, the differences from Python's `urllib` and the limits are in `docs/HTTPS.md`.
//! In short: a [`Client`] sends a [`Request`] under [`Options`] and gives a [`Response`] for
//! every answer of the server, whatever its status; everything else is an [`Error`].
//!
//! ```no_run
//! use std::time::Duration;
//! use workflow_platform::https::{Client, Options, Request};
//!
//! let client = Client::new(std::env::vars_os());
//! let options = Options::new(Duration::from_secs(60), 8 * 1024 * 1024);
//! let request = Request::get("https://example.org/").header("Accept", "text/plain");
//! let mut response = client.send(&request, &options)?;
//! let body = response.body_mut().read_to_vec()?;
//! # Ok::<(), workflow_platform::https::Error>(())
//! ```

mod certificate;
mod chain;
mod error;
mod interrupt;
mod proxy;
mod redirect;
mod tls;
mod transport;
mod trust;
mod tunnel;
mod url;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ureq::http::{self, HeaderMap, HeaderName, HeaderValue};

pub use error::{Error, ErrorKind, RedirectProblem, RedirectRefusal, TlsProblem};
pub use interrupt::Interrupt;
pub use proxy::unquote;
pub use redirect::{RedirectRules, RedirectStep};
pub use url::{Scheme, Url};

use proxy::ProxySettings;
use redirect::{Answer, Visited};
use transport::{Clock, Exchange, Exchanged, Lookup};
use trust::{Store, TrustSettings};

/// The User-Agent of a request that names none. GitHub's API refuses a request without one.
const USER_AGENT: &str = "workflow-platform";

/// Headers that never go to another origin. `urllib` keeps them; this module does not.
const CREDENTIALS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

/// Headers that frame the message or the connection: only this module sets them.
const FRAMING: [&str; 9] = [
    "connection",
    "content-length",
    "expect",
    "host",
    "keep-alive",
    "proxy-connection",
    "te",
    "transfer-encoding",
    "upgrade",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
}

/// A request. Nothing is checked before [`Client::send`].
#[derive(Clone)]
pub struct Request {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Request {
        Request {
            method: Method::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    /// A POST with `body`, which may be empty. No Content-Type is assumed.
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Request {
        Request {
            method: Method::Post,
            url: url.into(),
            headers: Vec::new(),
            body: Some(body.into()),
        }
    }

    /// Set a header; a second value for the same name replaces the first. The value is sent
    /// as Latin-1, as Python does.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Request {
        let name = name.into();
        self.headers
            .retain(|(other, _)| !other.eq_ignore_ascii_case(&name));
        self.headers.push((name, value.into()));
        self
    }

    fn checked_headers(&self) -> Result<HeaderMap, Error> {
        let mut out = HeaderMap::new();
        for (name, value) in &self.headers {
            // The value, and a name that is not one, stay out of the message.
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| Error::input("a header name has a character that is not allowed"))?;
            if FRAMING.contains(&name.as_str()) {
                return Err(Error::input(format!("the header {name} is not settable")));
            }
            let bad = || Error::input(format!("the value of the header {name} is not allowed"));
            let bytes = value
                .chars()
                .map(|c| u8::try_from(c).ok().filter(|_| !c.is_control()))
                .collect::<Option<Vec<u8>>>()
                .ok_or_else(bad)?;
            let mut value = HeaderValue::from_bytes(&bytes).map_err(|_| bad())?;
            value.set_sensitive(true);
            out.insert(name, value);
        }
        // As urllib does: no compressed answer, no second request on the connection.
        for (name, value) in [("accept-encoding", "identity"), ("user-agent", USER_AGENT)] {
            out.entry(name).or_insert(HeaderValue::from_static(value));
        }
        out.insert("connection", HeaderValue::from_static("close"));
        Ok(out)
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<_> = self.headers.iter().map(|(name, _)| name).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &url::redact(&self.url))
            .field("headers", &names)
            .field("body_len", &self.body.as_ref().map(Vec::len))
            .finish()
    }
}

/// The limits of a request, and who may end it.
#[derive(Debug, Clone)]
pub struct Options {
    operation_timeout: Duration,
    max_body: u64,
    deadline: Option<Instant>,
    redirects: RedirectRules,
    interrupt: Option<Interrupt>,
}

impl Options {
    /// `operation_timeout` bounds one step, as Python's `timeout` does: the name lookup, the
    /// whole connection setup, one send, one receive. It does not bound the request: a server
    /// that sends a byte now and then can hold it up, unless there is a deadline.
    /// `max_body` is the largest body, in bytes, that is read without an error.
    pub fn new(operation_timeout: Duration, max_body: u64) -> Options {
        Options {
            operation_timeout,
            max_body,
            deadline: None,
            redirects: RedirectRules::urllib(),
            interrupt: None,
        }
    }

    /// When the request must be over, its redirects and the reading of its body included.
    /// Several requests may share one deadline.
    pub fn deadline(mut self, deadline: Instant) -> Options {
        self.deadline = Some(deadline);
        self
    }

    /// The redirect rules; [`RedirectRules::urllib`] without this.
    pub fn redirects(mut self, redirects: RedirectRules) -> Options {
        self.redirects = redirects;
        self
    }

    pub fn interrupt(mut self, interrupt: Interrupt) -> Options {
        self.interrupt = Some(interrupt);
        self
    }
}

/// Sends requests. A clone shares the certificates, which are loaded for the first `https` request
/// and kept. A store that cannot be loaded is tried again for the next request.
#[derive(Clone)]
pub struct Client {
    proxies: ProxySettings,
    trust: TrustSettings,
    store: Arc<OnceLock<Arc<Store>>>,
    lookup: Lookup,
}

impl Client {
    /// `env` is the environment to take proxies and certificate places from, normally
    /// `std::env::vars_os()`. The process's own environment is not read.
    pub fn new(env: impl IntoIterator<Item = (OsString, OsString)>) -> Client {
        let env: Vec<_> = env.into_iter().collect();
        Client {
            proxies: ProxySettings::new(&env),
            trust: TrustSettings::new(&env),
            store: Arc::default(),
            lookup: transport::system_lookup(),
        }
    }

    /// Send `request`, follow its redirects, and return the head of the last answer. The body
    /// is read through the response, under the same limits.
    pub fn send(&self, request: &Request, options: &Options) -> Result<Response, Error> {
        let mut url = Url::parse(&request.url)?;
        let mut headers = request.checked_headers().map_err(|e| at(e, &url))?;
        if options.operation_timeout.is_zero() {
            return Err(at(Error::input("the operation timeout is zero"), &url));
        }
        let clock = Clock {
            operation: options.operation_timeout,
            deadline: options.deadline,
        };
        let (mut method, mut body) = (request.method, request.body.clone());
        let mut visited = Visited::default();
        loop {
            let sent = self
                .exchange(&url, method, &headers, body.take(), clock, options)
                .map_err(|e| at(e, &url))?;
            let status = sent.head.status.as_u16();
            let location = ["location", "uri"]
                .iter()
                .find_map(|name| sent.head.headers.get(*name))
                .map(latin1);
            let answer = Answer {
                url: &url,
                method,
                status,
                location,
            };
            let next = redirect::next(&options.redirects, &mut visited, &answer)
                .map_err(|e| at(e, &url))?;
            let Some(next) = next else {
                return Ok(Response {
                    status,
                    headers: Headers(sent.head.headers),
                    body: Body::new(sent.body, sent.watch, sent.guard, clock, options, &url),
                    url,
                });
            };
            // The rest of `sent` goes here, unread: its body is no one's.
            headers.remove(http::header::CONTENT_TYPE);
            if !url.same_origin(&next) {
                for name in CREDENTIALS {
                    headers.remove(name);
                }
            }
            method = Method::Get;
            url = next;
        }
    }

    fn store(&self) -> Result<Arc<Store>, Error> {
        if let Some(store) = self.store.get() {
            return Ok(Arc::clone(store));
        }
        let loaded = Arc::new(self.trust.load()?);
        // Another thread may have been first; then its store stays.
        Ok(Arc::clone(self.store.get_or_init(|| loaded)))
    }

    fn exchange(
        &self,
        url: &Url,
        method: Method,
        headers: &HeaderMap,
        body: Option<Vec<u8>>,
        clock: Clock,
        options: &Options,
    ) -> Result<Exchanged, Error> {
        let proxy = self.proxies.choose(url)?;
        let secure = |scheme| scheme == Scheme::Https;
        let store = if secure(url.scheme()) || proxy.as_ref().is_some_and(|p| secure(p.scheme)) {
            Some(self.store()?)
        } else {
            None
        };
        let mut request = http::Request::builder()
            .method(match method {
                Method::Get => http::Method::GET,
                Method::Post => http::Method::POST,
            })
            .uri(url.wire())
            .body(body)
            .map_err(|_| Error::input("the HTTP library refuses the request"))?;
        request.headers_mut().extend(headers.clone());
        transport::run(Exchange {
            request,
            proxy,
            store,
            lookup: Arc::clone(&self.lookup),
            clock,
            interrupt: options.interrupt.clone(),
        })
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("proxies", &self.proxies)
            .field("trust", &self.trust)
            .finish_non_exhaustive()
    }
}

fn at(e: Error, url: &Url) -> Error {
    e.at(&url.redacted())
}

fn latin1(value: &HeaderValue) -> String {
    value.as_bytes().iter().copied().map(char::from).collect()
}

/// The headers of a response.
#[derive(Clone)]
pub struct Headers(HeaderMap);

impl Headers {
    /// The first value of `name`, in any case, read as Latin-1 as Python does.
    pub fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).map(latin1)
    }

    /// Every header, repeated ones included, the names in lower case.
    pub fn iter(&self) -> impl Iterator<Item = (&str, String)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), latin1(value)))
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

/// The server's answer, with any status. Dropping it closes the connection.
#[derive(Debug)]
pub struct Response {
    status: u16,
    url: Url,
    headers: Headers,
    body: Body,
}

impl Response {
    pub fn status(&self) -> u16 {
        self.status
    }

    /// 200 to 299. Python raises `HTTPError` for any other status.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The standard phrase for the status, such as `Not Found`. The server's own phrase is
    /// not available.
    pub fn standard_reason(&self) -> Option<&'static str> {
        http::StatusCode::from_u16(self.status)
            .ok()?
            .canonical_reason()
    }

    /// The URL that answered, after redirects.
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    pub fn body_mut(&mut self) -> &mut Body {
        &mut self.body
    }

    pub fn into_body(self) -> Body {
        self.body
    }
}

/// The body of a response: a reader that keeps the request's limits. After an error every
/// further read gives the same error, so a failed body is never mistaken for a complete one.
pub struct Body {
    /// `None` after the end or an error: the connection is then closed.
    open: Option<Open>,
    failed: Option<Error>,
    clock: Clock,
    interrupt: Option<Interrupt>,
    max: u64,
    read: u64,
    url: String,
}

struct Open {
    reader: ureq::BodyReader<'static>,
    watch: transport::Watch,
    /// Ends a blocked read on an interrupt, for as long as the body is open.
    _guard: Option<interrupt::Guard>,
}

impl Body {
    fn new(
        body: ureq::Body,
        watch: transport::Watch,
        guard: Option<interrupt::Guard>,
        clock: Clock,
        options: &Options,
        url: &Url,
    ) -> Body {
        Body {
            open: Some(Open {
                reader: body.into_reader(),
                watch,
                _guard: guard,
            }),
            failed: None,
            clock,
            interrupt: options.interrupt.clone(),
            max: options.max_body,
            read: 0,
            url: url.redacted(),
        }
    }

    /// Read some bytes: at least one, unless the body is over or `buf` is empty.
    pub fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let result = self.advance(buf).map_err(|e| e.at(&self.url));
        if let Err(e) = &result {
            self.open = None;
            self.failed = Some(e.clone());
        }
        result
    }

    /// The rest of the body. Its size is bounded by [`Options::new`]'s `max_body`.
    pub fn read_to_vec(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        let mut buf = vec![0; 1 << 16];
        loop {
            match self.read_some(&mut buf)? {
                0 => return Ok(out),
                n => out.extend_from_slice(&buf[..n]),
            }
        }
    }

    fn interrupted(&self) -> bool {
        self.interrupt
            .as_ref()
            .is_some_and(Interrupt::is_interrupted)
    }

    fn advance(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() || self.open.is_none() {
            return Ok(0);
        }
        if self.interrupted() {
            return Err(transport::interrupted());
        }
        if self.clock.expired() {
            return Err(transport::deadline_passed());
        }
        let Some(open) = &mut self.open else {
            return Ok(0);
        };
        // One byte more than is allowed, to tell a full body from one that is too large.
        let room = (self.max - self.read).saturating_add(1);
        let want = usize::try_from(room).map_or(buf.len(), |room| room.min(buf.len()));
        let result = open.reader.read(&mut buf[..want]);
        let cut = open.watch.cut();
        // An interrupt closes the socket: whatever the read says then is not the server's.
        if !matches!(result, Ok(n) if n > 0) && self.interrupted() {
            return Err(transport::interrupted());
        }
        match result {
            Ok(0) => {
                if cut.is_some() {
                    return Err(transport::short_body(cut));
                }
                self.open = None;
                Ok(0)
            }
            Ok(n) => {
                self.read += n as u64;
                if self.read > self.max {
                    let detail = format!("the body is larger than {} bytes", self.max);
                    return Err(Error::new(ErrorKind::TooLarge, detail));
                }
                Ok(n)
            }
            Err(e) => Err(transport::explain_body(&e, cut, &self.clock)),
        }
    }
}

impl Read for Body {
    /// As [`Body::read_some`]; [`Error::from_io`] gets the error back.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(self.read_some(buf)?)
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Body")
            .field("read", &self.read)
            .field("max", &self.max)
            .field("open", &self.open.is_some())
            .finish_non_exhaustive()
    }
}
