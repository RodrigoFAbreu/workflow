//! The search path and the locale given to a program.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::shutil::samefile;

/// The `PATH` that finds nothing. An empty one means the current directory.
const NOWHERE: &str = "/nonexistent";

/// The entries of a `PATH` that are absolute and, once links and `..` are resolved, are not
/// `root` or below it. Without a `root` only the first rule holds. A missing `PATH` stays
/// missing; when no entry is left, the result finds no program.
pub fn trusted_path(path: Option<&OsStr>, root: Option<&Path>) -> Option<OsString> {
    let path = path?;
    // A relative root in a deleted working directory: nothing can be compared with it.
    let Ok(root) = root.map(py_realpath).transpose() else {
        return Some(NOWHERE.into());
    };
    let trusted = |entry: &&[u8]| {
        entry.starts_with(b"/")
            && root
                .as_deref()
                .is_none_or(|root| !leads_into(Path::new(OsStr::from_bytes(entry)), root))
    };
    let kept: Vec<&[u8]> = path
        .as_bytes()
        .split(|byte| *byte == b':')
        .filter(trusted)
        .collect();
    Some(if kept.is_empty() {
        NOWHERE.into()
    } else {
        OsString::from_vec(kept.join(&b':'))
    })
}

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

/// Compared as files, not as names: some file systems ignore case.
fn leads_into(entry: &Path, root: &Path) -> bool {
    py_realpath(entry).map_or(true, |place| {
        place
            .ancestors()
            .any(|folder| folder == root || samefile(folder, root))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted(path: &str, root: Option<&str>) -> String {
        let kept = trusted_path(Some(OsStr::new(path)), root.map(Path::new));
        kept.unwrap().into_string().unwrap()
    }

    #[test]
    fn a_missing_path_stays_missing() {
        assert_eq!(trusted_path(None, None), None);
        assert_eq!(trusted_path(None, Some(Path::new("/usr"))), None);
    }

    #[test]
    fn without_a_root_every_absolute_entry_stays() {
        assert_eq!(
            trusted(":bin:/usr/bin:./x:/:/usr/bin", None),
            "/usr/bin:/:/usr/bin"
        );
        assert_eq!(trusted("", None), NOWHERE);
        assert_eq!(trusted("bin:", None), NOWHERE);
    }

    #[test]
    fn an_entry_that_leads_into_the_root_goes() {
        assert_eq!(
            trusted("/none/a:/none/ab:/none", Some("/none/a")),
            "/none/ab:/none"
        );
        assert_eq!(trusted("/x/../none/a/b", Some("/none/a")), NOWHERE);
        assert_eq!(trusted("/none/a", Some("/")), NOWHERE);
    }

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
