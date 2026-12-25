//! URLs: the parts of CPython 3.14's `urllib.parse` that redirects and proxies need, and
//! [`Url`], the only form a request is ever sent to.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use super::error::Error;

/// `http` or `https`: nothing else is ever requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }
    pub(super) fn default_port(self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

/// `urllib.parse._urlsplit`: `None` marks an absent part, as in Python 3.14.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Split {
    pub scheme: Option<String>,
    pub netloc: Option<String>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

/// A URL that Python's `urlsplit` refuses with `ValueError`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BadUrl;

pub(super) fn urlsplit(url: &str) -> Result<Split, BadUrl> {
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    let mut scheme = None;
    if let Some((head, tail)) = rest.split_once(':') {
        if head.starts_with(|c: char| c.is_ascii_alphabetic())
            && head
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = Some(head.to_ascii_lowercase());
            rest = tail;
        }
    }
    let mut netloc = None;
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (host, tail) = after.split_at(end);
        check_netloc(host)?;
        netloc = Some(host.to_string());
        rest = tail;
    }
    let (rest, fragment) = cut(rest, '#');
    let (path, query) = cut(rest, '?');
    Ok(Split {
        scheme,
        netloc,
        path: path.to_string(),
        query,
        fragment,
    })
}

fn cut(text: &str, at: char) -> (&str, Option<String>) {
    match text.split_once(at) {
        Some((head, tail)) => (head, Some(tail.to_string())),
        None => (text, None),
    }
}

/// Python's bracket checks. A name outside ASCII is refused here too: Python would go on to
/// IDNA, which this module does not offer.
fn check_netloc(netloc: &str) -> Result<(), BadUrl> {
    if !netloc.is_ascii() {
        return Err(BadUrl);
    }
    if !netloc.contains(['[', ']']) {
        return Ok(());
    }
    let host = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let inside = host.strip_prefix('[').ok_or(BadUrl)?;
    let (address, tail) = inside.split_once(']').ok_or(BadUrl)?;
    if !(tail.is_empty() || tail.starts_with(':')) || address.parse::<Ipv6Addr>().is_err() {
        return Err(BadUrl);
    }
    Ok(())
}

/// `urllib.parse._urlunsplit`.
fn urlunsplit(parts: &Split) -> String {
    let mut url = String::new();
    if let Some(scheme) = parts.scheme.as_deref().filter(|s| !s.is_empty()) {
        url.push_str(scheme);
        url.push(':');
    }
    if let Some(netloc) = &parts.netloc {
        url.push_str("//");
        url.push_str(netloc);
        if !parts.path.is_empty() && !parts.path.starts_with('/') {
            url.push('/');
        }
    } else if parts.path.starts_with("//") {
        url.push_str("//");
    }
    url.push_str(&parts.path);
    if let Some(query) = &parts.query {
        url.push('?');
        url.push_str(query);
    }
    if let Some(fragment) = &parts.fragment {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

/// `urllib.parse.urlunparse(urlparse(url))` with the empty path of an absolute URL made `/`,
/// as `HTTPRedirectHandler.http_error_302` does it. Empty parts disappear on the way.
pub(super) fn tidy(mut parts: Split) -> String {
    let segment = parts.path.rfind('/').unwrap_or(0);
    if let Some(at) = parts.path[segment..].find(';') {
        // An empty parameter part loses its `;`; any other comes back unchanged.
        if segment + at + 1 == parts.path.len() {
            parts.path.pop();
        }
    }
    let empty = |part: &Option<String>| part.as_deref().is_none_or(str::is_empty);
    if empty(&parts.netloc) {
        let rooted = parts.path.is_empty() || parts.path.starts_with('/');
        parts.netloc = (!empty(&parts.scheme) && rooted).then(String::new);
    } else if parts.path.is_empty() {
        parts.path.push('/');
    }
    parts.query = parts.query.filter(|q| !q.is_empty());
    parts.fragment = parts.fragment.filter(|f| !f.is_empty());
    urlunsplit(&parts)
}

/// `urllib.parse.quote(text, encoding="iso-8859-1", safe=string.punctuation)`. Every character
/// of `text` stands for one byte.
pub(super) fn quote_latin1(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_graphic() {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", u32::from(c)));
        }
    }
    out
}

/// `urllib.parse.urljoin(base, url)` for an `http` or `https` base.
pub(super) fn urljoin(base: &str, url: &str) -> Result<String, BadUrl> {
    if url.is_empty() {
        return Ok(base.to_string());
    }
    let b = urlsplit(base)?;
    let mut u = urlsplit(url)?;
    if u.scheme.is_none() {
        u.scheme.clone_from(&b.scheme);
    }
    if u.scheme != b.scheme {
        return Ok(url.to_string());
    }
    if u.netloc.as_deref().is_some_and(|n| !n.is_empty()) {
        return Ok(urlunsplit(&u));
    }
    u.netloc = b.netloc;
    if u.path.is_empty() {
        u.path = b.path;
        if u.query.is_none() {
            u.query = b.query;
            if u.fragment.is_none() {
                u.fragment = b.fragment;
            }
        }
        return Ok(urlunsplit(&u));
    }
    let mut segments: Vec<&str> = Vec::new();
    if !u.path.starts_with('/') {
        // The base's last segment is not a directory, unless it is empty.
        segments.extend(b.path.split('/'));
        if segments.last().is_some_and(|last| !last.is_empty()) {
            segments.pop();
        }
        segments.extend(u.path.split('/'));
        // Empty segments go, except at the two ends.
        let last = segments.len() - 1;
        let mut at = 0;
        segments.retain(|segment| {
            let keep = at == 0 || at == last || !segment.is_empty();
            at += 1;
            keep
        });
    } else {
        segments.extend(u.path.split('/'));
    }
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if matches!(segments.last(), Some(&"." | &"..")) {
        resolved.push("");
    }
    let path = resolved.join("/");
    u.path = if path.is_empty() { "/".into() } else { path };
    Ok(urlunsplit(&u))
}

/// An absolute `http` or `https` URL that is safe to send: no control character, no space,
/// ASCII only, no user info, a plain host.
#[derive(Clone, PartialEq, Eq)]
pub struct Url {
    text: String,
    scheme: Scheme,
    host: String,
    port: Option<u16>,
    target: String,
}

impl Url {
    /// Parse a URL. The error never repeats the URL.
    pub fn parse(text: &str) -> Result<Url, Error> {
        let bad = |why: &str| Err(Error::input(format!("the URL is not acceptable: {why}")));
        if text.chars().any(|c| !c.is_ascii_graphic()) {
            return bad("it contains a control character, a space or a character outside ASCII");
        }
        let Ok(parts) = urlsplit(text) else {
            return bad("its host is not well formed");
        };
        let scheme = match parts.scheme.as_deref() {
            Some("http") => Scheme::Http,
            Some("https") => Scheme::Https,
            _ => return bad("its scheme is not http or https"),
        };
        let netloc = parts.netloc.unwrap_or_default();
        if netloc.contains('@') {
            return bad("it contains user info");
        }
        let Some((host, port)) = split_host_port(&netloc) else {
            return bad("its host or port is not valid");
        };
        let mut target = String::new();
        if !parts.path.starts_with('/') {
            target.push('/');
        }
        target.push_str(&parts.path);
        if let Some(query) = &parts.query {
            target.push('?');
            target.push_str(query);
        }
        // Python sends these as they are; the HTTP library accepts only their escapes.
        for (raw, escape) in [('"', "%22"), ('<', "%3C"), ('>', "%3E"), ('`', "%60")] {
            if target.contains(raw) {
                target = target.replace(raw, escape);
            }
        }
        let url = Url {
            text: text.to_string(),
            scheme,
            host,
            port,
            target,
        };
        if url.wire().parse::<ureq::http::Uri>().is_err() {
            return bad("the HTTP library refuses it");
        }
        Ok(url)
    }

    /// The URL in full, query included: do not log it.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The host in lower case, an IPv6 address in brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, written or implied.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(self.scheme.default_port())
    }

    /// Whether the host is `localhost` or a loopback address (the Manager's `_is_loopback`).
    pub fn is_loopback(&self) -> bool {
        let bare = self.host.trim_start_matches('[').trim_end_matches(']');
        self.host == "localhost"
            || bare.parse().is_ok_and(|ip| match ip {
                IpAddr::V4(v4) => v4.is_loopback(),
                IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                    Some(v4) => v4.is_loopback(),
                    None => v6.is_loopback(),
                },
            })
    }

    /// Scheme, host and port: what credentials are bound to.
    pub(super) fn same_origin(&self, other: &Url) -> bool {
        (self.scheme, &self.host, self.port()) == (other.scheme, &other.host, other.port())
    }

    /// `req.host` as urllib compares it with `no_proxy`.
    pub(super) fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    #[cfg(test)]
    pub(super) fn target(&self) -> &str {
        &self.target
    }

    /// What the HTTP library is given: no fragment, no user info.
    pub(super) fn wire(&self) -> String {
        format!(
            "{}://{}{}",
            self.scheme.as_str(),
            self.authority(),
            self.target
        )
    }

    /// The URL without its query and fragment, safe to show.
    pub fn redacted(&self) -> String {
        let (path, query) = match self.target.split_once('?') {
            Some((path, _)) => (path, "?..."),
            None => (self.target.as_str(), ""),
        };
        format!(
            "{}://{}{path}{query}",
            self.scheme.as_str(),
            self.authority()
        )
    }
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Url({})", self.redacted())
    }
}

/// `text` as it may be shown: a URL this module accepts without its query, else nothing of it.
pub(super) fn redact(text: &str) -> String {
    Url::parse(text).map_or_else(|_| "a URL not shown".into(), |url| url.redacted())
}

/// Host (lower case) and port of an authority without user info, as `http.client` reads them:
/// an empty port means the default. `None` when either is not valid.
pub(super) fn split_host_port(authority: &str) -> Option<(String, Option<u16>)> {
    let (host, port) = match authority.rfind(':') {
        Some(at) if authority.rfind(']').is_none_or(|end| at > end) => {
            (&authority[..at], &authority[at + 1..])
        }
        _ => (authority, ""),
    };
    let port = match port {
        "" => None,
        digits if digits.bytes().all(|b| b.is_ascii_digit()) => {
            Some(digits.parse().ok().filter(|p| *p != 0)?)
        }
        _ => return None,
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let valid = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => !host.is_empty() && host.chars().all(plain),
    };
    valid.then(|| (host.to_ascii_lowercase(), port))
}
