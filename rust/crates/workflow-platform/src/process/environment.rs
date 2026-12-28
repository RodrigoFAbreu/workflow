//! The search path and the locale given to a program.

use std::ffi::OsStr;

pub use workflow_core::programs::{leads_into, trusted_path};

/// The `LC_CTYPE` that a program gets when this process runs in the C or POSIX locale; `None`
/// leaves the variable as it is. `get` looks a variable up.
///
/// CPython sets the variable in its own environment when it starts in that locale (PEP 538), so
/// every program that the published Python starts inherits it. `PYTHONCOERCECLOCALE=0` turns
/// that off. A `LANG` or `LC_CTYPE` that names a locale that is not installed counts as C in
/// Python; that cannot be seen here without the C library.
pub fn coerced_ctype<V: AsRef<OsStr>>(get: impl Fn(&str) -> Option<V>) -> Option<&'static str> {
    let set = |name: &str| get(name).filter(|value| !value.as_ref().is_empty());
    let is = |value: &V, text: &str| value.as_ref() == text;
    if set("LC_ALL").is_some() || set("PYTHONCOERCECLOCALE").is_some_and(|v| is(&v, "0")) {
        return None;
    }
    let ctype = set("LC_CTYPE").or_else(|| set("LANG"));
    ctype
        .is_none_or(|name| is(&name, "C") || is(&name, "POSIX"))
        .then_some("C.UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_c_locale_is_coerced_as_python_does_at_startup() {
        let coerced = |given: &[(&str, &str)]| {
            coerced_ctype(|name| given.iter().find(|(key, _)| *key == name).map(|(_, v)| *v))
        };
        let changed: [&[(&str, &str)]; 5] = [
            &[],
            &[("LANG", "C")],
            &[("LANG", "POSIX"), ("LC_ALL", "")],
            &[("LANG", "en_US.UTF-8"), ("LC_CTYPE", "C")],
            &[("PYTHONCOERCECLOCALE", "warn")],
        ];
        for given in changed {
            assert_eq!(coerced(given), Some("C.UTF-8"), "{given:?}");
        }
        let kept: [&[(&str, &str)]; 4] = [
            &[("LC_ALL", "C")],
            &[("LANG", "C.UTF-8")],
            &[("LANG", "C"), ("PYTHONCOERCECLOCALE", "0")],
            &[("LC_CTYPE", "C.UTF-8"), ("LANG", "C")],
        ];
        for given in kept {
            assert_eq!(coerced(given), None, "{given:?}");
        }
    }
}
