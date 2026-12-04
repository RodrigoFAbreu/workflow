//! The trailer layer (port step 4b): a commit's trailers as the Workflow reads
//! them, through `git interpret-trailers --parse` and nothing else.

use std::path::Path;

use crate::git::{run_text, subprocess_run, Captured, CwdRepr, GitEnv, GitRunner, SubprocessCall};
use crate::pyfmt::py_strip;
use crate::pyfmt::splitlines;
use crate::wferr::Error;

/// The dict `_commit_trailers` returns: insertion order of the first
/// occurrence of a key, the last occurrence's value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trailers {
    entries: Vec<(String, String)>,
}

impl Trailers {
    /// `dict.__setitem__`: an existing key keeps its position.
    pub fn insert(&mut self, key: String, value: String) {
        match self.entries.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.entries.push((key, value)),
        }
    }

    /// `dict.get`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The loop at the end of `_commit_trailers` (workflow_state.py:2105-2111):
/// every line of `git interpret-trailers --parse`'s output with a `:`, split
/// at the first one, both sides stripped. Which lines are trailers at all
/// (only the last paragraph, with the first-line and continuation rules) is
/// git's decision; this does not second-guess it.
pub fn parse_trailer_lines(parsed: &str) -> Trailers {
    let mut trailers = Trailers::default();
    for line in splitlines(parsed, false) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        trailers.insert(py_strip(key).to_owned(), py_strip(value).to_owned());
    }
    trailers
}

/// `_commit_trailers(repo_root, commit)` (workflow_state.py:2096): `git log -1
/// --format=%B <commit>` (text, `check=True`) feeds `git interpret-trailers
/// --parse` (text in and out, `check=True`).
pub fn commit_trailers(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> Result<Trailers, Error> {
    let body = run_text(
        git,
        &["git", "log", "-1", "--format=%B", commit],
        repo_root,
        GitEnv::Inherit,
    )?;
    let done = subprocess_run(
        git,
        &SubprocessCall {
            argv: vec!["git".into(), "interpret-trailers".into(), "--parse".into()],
            cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: Some(body.into_bytes()),
            text: true,
            check: true,
            timeout: None,
        },
    )?;
    let Captured::Text(parsed) = done.stdout else {
        unreachable!("text mode")
    };
    Ok(parse_trailer_lines(&parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_duplicate_wins_in_first_position() {
        let t = parse_trailer_lines("A: 1\nB: 2\nA: 3\nnot a trailer\n x:y \n");
        let v: Vec<_> = t.iter().collect();
        assert_eq!(v, vec![("A", "3"), ("B", "2"), ("x", "y")]);
    }

    #[test]
    fn value_keeps_later_colons() {
        let t = parse_trailer_lines("Workflow-Url: https://x/y:1\n");
        assert_eq!(t.get("Workflow-Url"), Some("https://x/y:1"));
    }
}
