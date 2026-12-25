//! Port of `workflow_manager/child_env.py`: the environment of every program the Manager starts.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use workflow_platform::process::trusted_path;

use crate::compatibility::Environment;

/// This process's environment, with the `PATH` that [`trusted_path`] gives for `target`.
pub fn child_env(target: &Path) -> Environment {
    let mut env: Environment = environ().into_iter().collect();
    let path = env.get(OsStr::new("PATH"));
    if let Some(path) = trusted_path(path.map(|path| path.as_os_str()), Some(target)) {
        env.insert("PATH".into(), path);
    }
    env
}

/// `dict(os.environ)`, in the order of the process's environment.
pub fn environ() -> Vec<(OsString, OsString)> {
    first_values(std::env::vars_os())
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

#[cfg(test)]
mod tests {
    use super::*;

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
