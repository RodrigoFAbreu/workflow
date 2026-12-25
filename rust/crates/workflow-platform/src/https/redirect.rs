//! Redirects, as CPython 3.14's `HTTPRedirectHandler` decides them, with the caller's rule
//! for the target on top. The HTTP library never follows one itself.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::error::{Error, RedirectProblem, RedirectRefusal};
use super::url::{quote_latin1, tidy, urljoin, urlsplit, Scheme, Url};
use super::Method;

/// One redirect that is about to be followed.
#[derive(Debug, Clone, Copy)]
pub struct RedirectStep<'a> {
    pub from: &'a Url,
    pub to: &'a Url,
    pub status: u16,
}

type Check = dyn Fn(&RedirectStep<'_>) -> Result<(), RedirectProblem> + Send + Sync;

/// Which redirects are followed.
#[derive(Clone)]
pub struct RedirectRules {
    follow: bool,
    max_targets: usize,
    max_repeats: usize,
    check: Arc<Check>,
}

impl RedirectRules {
    /// The rule of the Controller's notifier, `_NoRedirect`: every 3xx answer is the response,
    /// whatever its `Location` holds.
    pub fn none() -> RedirectRules {
        RedirectRules {
            follow: false,
            ..RedirectRules::urllib()
        }
    }

    /// `urllib`'s own rules: any `http` or `https` target, 10 different targets, 4 times each.
    pub fn urllib() -> RedirectRules {
        RedirectRules {
            follow: true,
            max_targets: 10,
            max_repeats: 4,
            check: Arc::new(|_| Ok(())),
        }
    }

    /// The Manager's `_RedirectHandler`: at most `max_targets` different targets, to any host,
    /// never from `https` to `http`, and `http` only to a loopback host.
    pub fn never_weaker(max_targets: usize) -> RedirectRules {
        RedirectRules::urllib()
            .max_targets(max_targets)
            .check(|step| match (step.from.scheme(), step.to.scheme()) {
                (_, Scheme::Https) => Ok(()),
                (Scheme::Https, Scheme::Http) => Err(RedirectProblem::DropsHttps),
                (Scheme::Http, Scheme::Http) if step.to.is_loopback() => Ok(()),
                (Scheme::Http, Scheme::Http) => Err(RedirectProblem::PlainHttp),
            })
    }

    /// How many different targets are followed (`max_redirections`). As in Python, one target
    /// may come back up to 4 times, so a cycle can take more requests than this.
    pub fn max_targets(mut self, max_targets: usize) -> RedirectRules {
        self.max_targets = max_targets;
        self
    }

    /// Replace the rule for the target. A refusal is normally [`RedirectProblem::Policy`].
    pub fn check(
        mut self,
        check: impl Fn(&RedirectStep<'_>) -> Result<(), RedirectProblem> + Send + Sync + 'static,
    ) -> RedirectRules {
        self.check = Arc::new(check);
        self
    }
}

impl fmt::Debug for RedirectRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedirectRules")
            .field("follow", &self.follow)
            .field("max_targets", &self.max_targets)
            .field("max_repeats", &self.max_repeats)
            .finish_non_exhaustive()
    }
}

/// How often each target was followed in one request: Python's `redirect_dict`.
#[derive(Default)]
pub(super) struct Visited(HashMap<String, usize>);

/// The response that may be a redirect.
pub(super) struct Answer<'a> {
    pub url: &'a Url,
    pub method: Method,
    pub status: u16,
    /// The first `Location` header, else the first `URI` header, one character per byte.
    pub location: Option<String>,
}

/// The target to request next, or `None` when the answer is the caller's to see. The next
/// request is a GET without a body in every case Python follows.
pub(super) fn next(
    rules: &RedirectRules,
    visited: &mut Visited,
    answer: &Answer<'_>,
) -> Result<Option<Url>, Error> {
    if !rules.follow || !matches!(answer.status, 301 | 302 | 303 | 307 | 308) {
        return Ok(None);
    }
    let Some(location) = &answer.location else {
        return Ok(None);
    };
    let refuse = |problem: RedirectProblem, to: &str| {
        let refusal = RedirectRefusal {
            problem,
            from: answer.url.as_str().to_string(),
            to: to.to_string(),
        };
        Err(Error::refused(refusal, answer.status))
    };
    let Ok(parts) = urlsplit(location) else {
        return refuse(RedirectProblem::InvalidTarget, location);
    };
    // `ftp` passes this check in Python. Here it does not: nothing could fetch it.
    if !matches!(parts.scheme.as_deref(), None | Some("http" | "https")) {
        return refuse(RedirectProblem::Scheme, location);
    }
    let Ok(target) = urljoin(answer.url.as_str(), &quote_latin1(&tidy(parts))) else {
        return refuse(RedirectProblem::InvalidTarget, location);
    };
    let parsed = Url::parse(&target);
    if let Ok(to) = &parsed {
        let step = RedirectStep {
            from: answer.url,
            to,
            status: answer.status,
        };
        if let Err(problem) = (rules.check)(&step) {
            return refuse(problem, &target);
        }
    }
    if answer.method == Method::Post && matches!(answer.status, 307 | 308) {
        return Ok(None);
    }
    let Ok(to) = parsed else {
        return refuse(RedirectProblem::InvalidTarget, &target);
    };
    // Python's first redirect is not checked against the limits.
    let seen = visited.0.get(&target).copied().unwrap_or(0);
    if !visited.0.is_empty() && (seen >= rules.max_repeats || visited.0.len() >= rules.max_targets)
    {
        return refuse(RedirectProblem::Limit, &target);
    }
    visited.0.insert(target, seen + 1);
    Ok(Some(to))
}
