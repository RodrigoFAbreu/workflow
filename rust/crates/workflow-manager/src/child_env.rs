//! Port of `workflow_manager/child_env.py`: the environment of every program the Manager starts.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use workflow_platform::process::{coerced_ctype, trusted_path};

use crate::compatibility::Environment;

/// This process's environment, with the `LC_CTYPE` of [`coerced_ctype`] and the `PATH` that
/// [`trusted_path`] gives for `target`.
pub fn child_env(target: &Path) -> Environment {
    for_child(environ().into_iter().collect(), target)
}

fn for_child(mut env: Environment, target: &Path) -> Environment {
    if let Some(value) = coerced_ctype(|name| env.get(OsStr::new(name))) {
        env.insert("LC_CTYPE".into(), value.into());
    }
    let path = env.get(OsStr::new("PATH"));
    let roots = [target.to_path_buf()];
    if let Some(path) = trusted_path(path.map(|path| path.as_os_str()), &roots) {
        env.insert("PATH".into(), path);
    }
    env
}

/// `dict(os.environ)`, in the order of the process's environment.
pub fn environ() -> Vec<(OsString, OsString)> {
    first_values(std::env::vars_os().map(as_in_python))
}

/// Of a name set twice, the first value. `std::env::var_os` finds that one too.
fn first_values(
    variables: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    let mut names = BTreeSet::new();
    variables
        .filter(|(name, _)| names.insert(name.clone()))
        .collect()
}

/// `=a=b` is the name `=a` for `std`. `os.environ` has an empty name for it, and Popen takes no
/// other name with an equals sign.
fn as_in_python((name, value): (OsString, OsString)) -> (OsString, OsString) {
    match name.as_bytes().strip_prefix(b"=") {
        Some(rest) => {
            let value = [rest, b"=", value.as_bytes()].concat();
            (OsString::new(), OsString::from_vec(value))
        }
        None => (name, value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_begins_with_an_equals_sign_is_empty() {
        let made = |name: &str, value: &str| {
            let (name, value) = as_in_python((name.into(), value.into()));
            [name, value].map(|text| text.into_string().unwrap())
        };
        assert_eq!(made("=a", "b"), ["", "a=b"]);
        assert_eq!(made("a", "=b"), ["a", "=b"]);
    }

    fn environment(pairs: &[(&str, &str)]) -> Environment {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn a_child_gets_the_locale_and_the_path() {
        let given = environment(&[("LANG", "C"), ("PATH", "bin:/bin"), ("X", "1")]);
        let mut expected = environment(&[("LC_CTYPE", "C.UTF-8"), ("PATH", "/bin")]);
        expected.extend(environment(&[("LANG", "C"), ("X", "1")]));
        assert_eq!(for_child(given, Path::new("/nowhere")), expected);
    }

    #[test]
    fn of_a_name_set_twice_the_first_value_counts() {
        let given = [
            ("PATH", "/a"),
            ("X", ""),
            ("PATH", "/b"),
            ("A", "1"),
            ("X", "2"),
        ];
        let made = first_values(
            given
                .iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
        let kept: Vec<_> = made
            .iter()
            .map(|(name, value)| (name.to_str().unwrap(), value.to_str().unwrap()))
            .collect();
        assert_eq!(kept, [("PATH", "/a"), ("X", ""), ("A", "1")]);
    }
}
