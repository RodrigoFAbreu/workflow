//! `pathlib.PurePosixPath` text of a path.

/// `str(Path(base).joinpath(*parts))` for POSIX paths: empty and `.` components
/// vanish, `..` stays, a leading `//` (exactly two slashes) is kept, an empty
/// result is `.`. A part that starts with `/` restarts the path, as pathlib does.
pub fn posix_join(base: &str, parts: &[&str]) -> String {
    let mut root = "";
    let mut comps: Vec<&str> = Vec::new();
    for piece in std::iter::once(base).chain(parts.iter().copied()) {
        if piece.starts_with('/') {
            let slashes = piece.len() - piece.trim_start_matches('/').len();
            root = if slashes == 2 { "//" } else { "/" };
            comps.clear();
        }
        comps.extend(piece.split('/').filter(|c| !c.is_empty() && *c != "."));
    }
    let body = comps.join("/");
    match (root, body.is_empty()) {
        ("", true) => ".".to_string(),
        (r, _) => format!("{r}{body}"),
    }
}

/// `str(PurePosixPath(s))`: collapses `//` (two leading slashes are kept),
/// drops `.` components and a trailing slash; the empty path is `.`.
pub fn py_path_str(s: &str) -> String {
    posix_join(s, &[])
}

/// `str(Path(base) / rel)` for POSIX strings: an absolute `rel` replaces the base.
pub fn py_path_join(base: &str, rel: &str) -> String {
    posix_join(base, &[rel])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_str_matches_pathlib() {
        assert_eq!(py_path_str("a//b/./c/"), "a/b/c");
        assert_eq!(py_path_str("//a"), "//a");
        assert_eq!(py_path_str("///a"), "/a");
        assert_eq!(py_path_str(""), ".");
        assert_eq!(py_path_join(".", "x/y"), "x/y");
        assert_eq!(py_path_join("/r", "/abs"), "/abs");
    }

    #[test]
    fn join_matches_pathlib() {
        assert_eq!(posix_join("a//b/./c/", &["d"]), "a/b/c/d");
        assert_eq!(posix_join(".", &["x"]), "x");
        assert_eq!(posix_join("", &[]), ".");
        assert_eq!(posix_join("//r", &["x"]), "//r/x");
        assert_eq!(posix_join("///r", &["x"]), "/r/x");
        // A base of `/` or `//` keeps its root exactly (checked against Python 3.14).
        assert_eq!(py_path_join("/", "a"), "/a");
        assert_eq!(py_path_join("/", ""), "/");
        assert_eq!(py_path_join("//", "a"), "//a");
        assert_eq!(py_path_join("//", ""), "//");
    }
}
