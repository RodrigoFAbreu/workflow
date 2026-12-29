//! Port of `workflow_manager/child_env.py`: the environment of every program the Manager starts, and where
//! the program is looked up. The rules are those of `workflow_core::programs` and
//! `workflow_core::git_environment`; here is what the Manager applies them to.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use workflow_core::git_environment::is_kept;
use workflow_core::programs::{is_home_folder, program_for, repository_folders, trusted_path};
use workflow_core::pyfmt::os::py_realpath;
use workflow_platform::process::coerced_ctype;

use crate::compatibility::Environment;

/// The folders that no program is taken from: every checkout of the repositories that hold `target`,
/// and `target` itself. The home folder is never one of them.
pub fn target_folders(target: &Path) -> Vec<PathBuf> {
    let place = py_realpath(target).unwrap_or_else(|_| target.to_owned());
    let mut folders = repository_folders(&place);
    if !folders.contains(&place) && !is_home_folder(&place) {
        folders.push(place);
    }
    folders
}

/// This process's environment for a program that works on `target`: the `PATH` that [`trusted_path`]
/// leaves outside [`target_folders`], of the `GIT_*` variables those that [`is_kept`] names, and the
/// `LC_CTYPE` of [`coerced_ctype`].
pub fn child_env(target: &Path) -> Environment {
    for_child(environ().into_iter().collect(), &target_folders(target))
}

/// What to start for the program `name` with the environment `env` of [`child_env`]: the name, or a
/// file when the `PATH` would first find one that leads into [`target_folders`].
pub fn program(name: &OsStr, env: &Environment, target: &Path) -> OsString {
    program_for(name, env.get(OsStr::new("PATH")), &target_folders(target))
}

fn for_child(mut env: Environment, folders: &[PathBuf]) -> Environment {
    env.retain(|name, _| is_kept(name.as_bytes()));
    if let Some(value) = coerced_ctype(|name| env.get(OsStr::new(name))) {
        env.insert("LC_CTYPE".into(), value.into());
    }
    let path = env.get(OsStr::new("PATH"));
    if let Some(path) = trusted_path(path.map(|path| path.as_os_str()), folders) {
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
        assert_eq!(for_child(given, &["/nowhere".into()]), expected);
    }

    #[test]
    fn a_child_gets_the_git_variables_of_the_list() {
        let kept = [
            ("GIT_ASKPASS", "a"),
            ("GIT_AUTHOR_NAME", "b"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "c.d"),
            ("GIT_CONFIG_VALUE_0", "e"),
            ("GIT_CONFIG_PARAMETERS", "'f.g=h'"),
            ("LC_ALL", "C"),
        ];
        let mut given = environment(&kept);
        given.extend(environment(&[
            ("GIT_DIR", "/x"),
            ("GIT_EXTERNAL_DIFF", "x"),
            ("GIT_EXEC_PATH", "/x"),
            ("GIT_A_LATER_ONE", "x"),
        ]));
        assert_eq!(for_child(given, &[]), environment(&kept));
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
