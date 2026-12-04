//! `os.path` (`posixpath`) functions on byte strings, the form the OS and `surrogateescape`
//! names share: `normpath`, `join` and `dirname`. (`pathlib`'s own normalisation is in
//! [`super::os`] and [`super::path`]; the two differ: `posixpath.normpath` resolves `..`.)

/// `os.path.normpath` of a POSIX path.
pub fn normpath(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return b".".to_vec();
    }
    let initial = if path.starts_with(b"//") && !path.starts_with(b"///") {
        2
    } else {
        usize::from(path.starts_with(b"/"))
    };
    let mut new: Vec<&[u8]> = Vec::new();
    for comp in path.split(|b| *b == b'/') {
        if comp.is_empty() || comp == b"." {
            continue;
        }
        if comp != b".." || (initial == 0 && new.is_empty()) || new.last() == Some(&&b".."[..]) {
            new.push(comp);
        } else if !new.is_empty() {
            new.pop();
        }
    }
    let mut out = vec![b'/'; initial];
    out.extend(new.join(&b'/'));
    if out.is_empty() {
        b".".to_vec()
    } else {
        out
    }
}

/// `os.path.join(a, *rest)` on bytes.
pub fn join(base: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut out = base.to_vec();
    for p in parts {
        if p.starts_with(b"/") {
            out = p.to_vec();
        } else if out.is_empty() || out.ends_with(b"/") {
            out.extend_from_slice(p);
        } else {
            out.push(b'/');
            out.extend_from_slice(p);
        }
    }
    out
}

/// `os.path.split(path)`: the head (without its trailing slashes unless it is all slashes) and
/// the tail.
pub fn split(path: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let i = path.iter().rposition(|b| *b == b'/').map_or(0, |i| i + 1);
    let (head, tail) = (&path[..i], &path[i..]);
    let head = if !head.is_empty() && head.iter().any(|b| *b != b'/') {
        let mut n = head.len();
        while n > 0 && head[n - 1] == b'/' {
            n -= 1;
        }
        &head[..n]
    } else {
        head
    };
    (head.to_vec(), tail.to_vec())
}

/// `os.path.dirname(path)`.
pub fn dirname(path: &[u8]) -> Vec<u8> {
    let i = path.iter().rposition(|b| *b == b'/').map_or(0, |i| i + 1);
    let head = &path[..i];
    if !head.is_empty() && head.iter().any(|b| *b != b'/') {
        {
            let mut n = head.len();
            while n > 0 && head[n - 1] == b'/' {
                n -= 1;
            }
            head[..n].to_vec()
        }
    } else {
        head.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normpath_follows_posixpath() {
        for (inp, want) in [
            ("", "."),
            ("a//b/./c", "a/b/c"),
            ("a/../b", "b"),
            ("../a", "../a"),
            ("/../a", "/a"),
            ("//a", "//a"),
            ("///a", "/a"),
            ("a/..", "."),
            ("./", "."),
        ] {
            assert_eq!(normpath(inp.as_bytes()), want.as_bytes(), "{inp:?}");
        }
    }

    #[test]
    fn join_and_dirname_follow_posixpath() {
        assert_eq!(join(b"/a", &[b"", b"x"]), b"/a/x");
        assert_eq!(join(b"/a/", &[b"x"]), b"/a/x");
        assert_eq!(join(b"/a", &[b"/b"]), b"/b");
        assert_eq!(dirname(b"a/b"), b"a");
        assert_eq!(dirname(b"b"), b"");
        assert_eq!(dirname(b"/b"), b"/");
        assert_eq!(dirname(b"a//b"), b"a");
    }
}
