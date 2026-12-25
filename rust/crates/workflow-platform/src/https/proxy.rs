//! The proxy for a request, chosen from an environment with the rules of CPython 3.14's
//! `getproxies_environment`, `proxy_bypass_environment` and `ProxyHandler`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;

use super::error::{Error, ErrorKind};
use super::url::{split_host_port, Scheme, Url};

/// The proxy variables of an environment, by lower-case name without `_proxy`.
#[derive(Clone, Default)]
pub(super) struct ProxySettings(HashMap<String, String>);

/// One proxy to use. Its credentials are never shown.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct ProxyChoice {
    /// How the proxy itself is spoken to.
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    pub credentials: Option<(String, String)>,
}

impl fmt::Debug for ProxyChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyChoice")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("credentials", &self.credentials.as_ref().map(|_| "..."))
            .finish()
    }
}

impl ProxySettings {
    /// `getproxies_environment`. The order matters only between names that differ in case.
    pub fn new(env: &[(OsString, OsString)]) -> ProxySettings {
        let mut found = HashMap::new();
        let mut lower_case = Vec::new();
        for (name, value) in env {
            let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
            let Some(cut) = name.len().checked_sub(6) else {
                continue;
            };
            let Some(suffix) = name.get(cut..).filter(|s| s.eq_ignore_ascii_case("_proxy")) else {
                continue;
            };
            let kind = name[..cut].to_lowercase();
            if suffix == "_proxy" {
                lower_case.push((kind.clone(), value.to_string()));
            }
            if !value.is_empty() {
                found.insert(kind, value.into_owned());
            }
        }
        // In a CGI script HTTP_PROXY may come from a request's `Proxy:` header.
        if env.iter().any(|(name, _)| name == "REQUEST_METHOD") {
            found.remove("http");
        }
        for (kind, value) in lower_case {
            if value.is_empty() {
                found.remove(&kind);
            } else {
                found.insert(kind, value);
            }
        }
        ProxySettings(found)
    }

    /// The proxy for `url`, or `None` for a direct connection.
    pub fn choose(&self, url: &Url) -> Result<Option<ProxyChoice>, Error> {
        let Some(setting) = self.0.get(url.scheme().as_str()) else {
            return Ok(None);
        };
        let unusable = |why: &str| {
            let name = url.scheme().as_str();
            Error::new(
                ErrorKind::Proxy,
                format!("the {name}_proxy setting is not usable: {why}"),
            )
        };
        // Python reads the setting before it asks whether the host is excluded.
        let parts = split_proxy(setting).ok_or_else(|| unusable("it has no authority"))?;
        if self.bypass(&url.authority()) {
            return Ok(None);
        }
        // For an https target Python ignores the scheme of the proxy URL: the tunnel starts
        // in plain text, and a missing port means 443.
        let (scheme, default_port) = match (parts.scheme.as_deref(), url.scheme()) {
            (None | Some("http" | "https"), Scheme::Https) => (Scheme::Http, 443),
            (None | Some("http"), Scheme::Http) => (Scheme::Http, 80),
            (Some("https"), Scheme::Http) => (Scheme::Https, 443),
            _ => return Err(unusable("only http and https proxies are supported")),
        };
        let (host, port) = split_host_port(&unquote(&parts.host_port))
            .ok_or_else(|| unusable("its host or port is not valid"))?;
        // Python sends credentials only when both halves are there.
        let credentials = match (parts.user, parts.password) {
            (Some(user), Some(password)) if !user.is_empty() && !password.is_empty() => {
                Some((unquote(&user), unquote(&password)))
            }
            _ => None,
        };
        Ok(Some(ProxyChoice {
            scheme,
            host,
            port: port.unwrap_or(default_port),
            credentials,
        }))
    }

    /// `proxy_bypass_environment`: `host` may carry a port.
    fn bypass(&self, host: &str) -> bool {
        let Some(excluded) = self.0.get("no") else {
            return false;
        };
        if excluded == "*" {
            return true;
        }
        let host = host.to_lowercase();
        let host_only = match host.rsplit_once(':') {
            Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                name
            }
            _ => host.as_str(),
        };
        excluded.split(',').map(str::trim).any(|name| {
            let name = name.trim_start_matches('.').to_lowercase();
            let under = |host: &str| {
                host.strip_suffix(name.as_str())
                    .is_some_and(|head| head.is_empty() || head.ends_with('.'))
            };
            !name.is_empty() && (under(host_only) || under(&host))
        })
    }
}

impl fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut kinds: Vec<_> = self.0.keys().collect();
        kinds.sort();
        f.debug_tuple("ProxySettings").field(&kinds).finish()
    }
}

struct ProxyParts {
    scheme: Option<String>,
    user: Option<String>,
    password: Option<String>,
    host_port: String,
}

/// `urllib.request._parse_proxy`; `None` for its `ValueError`.
fn split_proxy(proxy: &str) -> Option<ProxyParts> {
    // `_splittype`: a type is one or more characters other than `/` and `:`, then `:`.
    let (scheme, rest) = match proxy.find(['/', ':']) {
        Some(at) if at > 0 && proxy[at..].starts_with(':') => {
            (Some(proxy[..at].to_lowercase()), &proxy[at + 1..])
        }
        _ => (None, proxy),
    };
    let (scheme, authority) = if rest.starts_with('/') {
        let after = rest.strip_prefix("//")?;
        let from = after.find('@').unwrap_or(0);
        let end = after[from..].find('/').map_or(after.len(), |at| from + at);
        (scheme, &after[..end])
    } else {
        (None, proxy)
    };
    let (user_info, host_port) = match authority.rsplit_once('@') {
        Some((user_info, host_port)) => (Some(user_info), host_port),
        None => (None, authority),
    };
    let (user, password) = match user_info.map(|u| (u, u.split_once(':'))) {
        None => (None, None),
        Some((_, Some((user, password)))) => (Some(user), Some(password)),
        Some((user, None)) => (Some(user), None),
    };
    Some(ProxyParts {
        scheme,
        user: user.map(str::to_string),
        password: password.map(str::to_string),
        host_port: host_port.to_string(),
    })
}

/// `urllib.parse.unquote`: an escape that is not one stays as it is.
pub fn unquote(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |i: usize| bytes.get(i).and_then(|b| char::from(*b).to_digit(16));
        match (bytes[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
