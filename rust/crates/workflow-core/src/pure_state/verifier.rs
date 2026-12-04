//! The helpers of the isolated completion-obligation verifier (lines 13159 to 13300), the git
//! blob identity (line 12650) and the two declaration parsers (lines 11710 and 11936).

use serde_json::Value;

use crate::constants::VERIFIER_SOURCE_ROOT;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_iter, py_subscript};
use crate::pyfmt::{py_path_str, py_repr_str, py_repr_value, py_str_value, py_type_name};

fn builtin(class: &'static str, message: String) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `_module_candidate_paths(source_root, dotted_name)` (line 13159): the two files a dotted
/// module name can be, `<root>/<a/b>.py` and `<root>/<a/b>/__init__.py`.
pub fn module_candidate_paths(
    source_root: &Value,
    dotted_name: &Value,
) -> Result<Vec<String>, WorkflowError> {
    let Value::String(dotted) = dotted_name else {
        return Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'replace'",
                py_type_name(dotted_name)
            ),
        ));
    };
    let base = dotted.replace('.', "/");
    let root = py_str_value(source_root);
    Ok(vec![
        format!("{root}/{base}.py"),
        format!("{root}/{base}/__init__.py"),
    ])
}

/// `_census_module_names(census)` (line 13248): the importable module name of each census entry
/// under `VERIFIER_SOURCE_ROOT`; an entry that is neither a module nor a package gives none.
pub fn census_module_names(census: &Value) -> Result<Vec<String>, WorkflowError> {
    let prefix = format!("{}/", VERIFIER_SOURCE_ROOT.trim_end_matches('/'));
    let mut names = Vec::new();
    for entry in py_iter(census)? {
        let rel = py_subscript(&entry, "path")?;
        let Value::String(rel) = rel else {
            return Err(builtin(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'startswith'",
                    py_type_name(rel)
                ),
            ));
        };
        let rel = rel.strip_prefix(&prefix).unwrap_or(rel);
        if let Some(pkg) = rel.strip_suffix("/__init__.py") {
            names.push(pkg.replace('/', "."));
        } else if let Some(module) = rel.strip_suffix(".py") {
            names.push(module.replace('/', "."));
        }
    }
    Ok(names)
}

/// `_build_verifier_driver(scratch_dir, entry_module, conformance_name, repo_root, commit,
/// module_names)` (line 13281): the source of the isolated driver script. `scratch_dir` and
/// `repo_root` are the text of the `Path`s; the other arguments are formatted as the f-string
/// does (`str()` for the two names, `repr()` for the commit and the module names).
pub fn build_verifier_driver(
    scratch_dir: &str,
    entry_module: &Value,
    conformance_name: &Value,
    repo_root: &str,
    commit: &Value,
    module_names: &Value,
) -> String {
    let scratch = py_repr_str(&py_path_str(scratch_dir));
    let mut src = String::new();
    src.push_str("import json, sys\n");
    src.push_str(&format!("sys.path.insert(0, {scratch})\n"));
    src.push_str("try:\n");
    src.push_str(&format!(
        "    import {} as _verifier_module\n",
        py_str_value(entry_module)
    ));
    src.push_str(&format!(
        "    _result = _verifier_module.{}({}, {})\n",
        py_str_value(conformance_name),
        py_repr_str(&py_path_str(repo_root)),
        py_repr_value(commit)
    ));
    src.push_str("except Exception as _exc:\n");
    src.push_str("    print(json.dumps({'status': 'ERROR', 'detail': repr(_exc)}))\n");
    src.push_str("    sys.exit(1)\n");
    src.push_str(&format!("_scratch = {scratch}\n"));
    src.push_str(&format!("for _name in {}:\n", py_repr_value(module_names)));
    src.push_str("    _mod = sys.modules.get(_name)\n");
    src.push_str("    _f = getattr(_mod, '__file__', None) if _mod is not None else None\n");
    src.push_str("    if _f is not None and not str(_f).startswith(_scratch):\n");
    src.push_str(
        "        print(json.dumps({'status': 'ERROR', 'detail': 'module ' + _name + ' resolved \
         outside the scratch tree: ' + str(_f)}))\n",
    );
    src.push_str("        sys.exit(1)\n");
    src.push_str("print(json.dumps(_result))\n");
    src
}

/// SHA-1 (FIPS 180-4), for the git blob identity only: the workspace's hash dependency is
/// `sha2`, and a git object name is a SHA-1 by definition.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// `_git_blob_sha1(data)` (line 12650): `sha1(b"blob <len>\0" + data)`, lowercase hex.
pub fn git_blob_sha1(data: &[u8]) -> String {
    let mut object = format!("blob {}\0", data.len()).into_bytes();
    object.extend_from_slice(data);
    sha1(&object).iter().map(|b| format!("{b:02x}")).collect()
}

fn text_of(value: &Value) -> Result<&str, WorkflowError> {
    value.as_str().ok_or_else(|| {
        builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(value)
            ),
        )
    })
}

fn skip_blanks(line: &str) -> &str {
    line.trim_start_matches([' ', '\t'])
}

/// Matches `^[ \t]*<head><value>[ \t]*$` on one line (the line holds no `\n`), where `head` is
/// the literal that follows the optional hashes; returns the value matched.
fn declaration<'a>(line: &'a str, hashes: bool, head: &str, values: &[&'a str]) -> Option<&'a str> {
    let mut rest = skip_blanks(line);
    if hashes {
        let n = rest.bytes().take_while(|b| *b == b'#').count().min(2);
        rest = skip_blanks(&rest[n..]);
    }
    let rest = skip_blanks(rest.strip_prefix(head)?);
    values.iter().copied().find(|v| {
        rest.strip_prefix(v)
            .is_some_and(|tail| skip_blanks(tail).is_empty())
    })
}

/// `_parse_state_writer_declarations(text)` (line 11710): every `state_writer:` value
/// (`true`, `false` or `"publisher"`, quotes stripped) in encounter order. A comment prefix of up
/// to two `#` is allowed. `TypeError` for a non-string `text`, as from `re`.
pub fn parse_state_writer_declarations(text: &Value) -> Result<Vec<String>, WorkflowError> {
    Ok(text_of(text)?
        .split('\n')
        .filter_map(|line| {
            declaration(
                line,
                true,
                "state_writer:",
                &["true", "false", "\"publisher\""],
            )
        })
        .map(|v| v.trim_matches('"').to_string())
        .collect())
}

/// `_parse_review_subject_declarations(text)` (line 11936): every `review-subject:` value
/// (`bundle`, `verdict` or `none`) in encounter order.
pub fn parse_review_subject_declarations(text: &Value) -> Result<Vec<String>, WorkflowError> {
    Ok(text_of(text)?
        .split('\n')
        .filter_map(|line| {
            declaration(
                line,
                false,
                "review-subject:",
                &["bundle", "verdict", "none"],
            )
        })
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sha1_matches_git() {
        assert_eq!(
            git_blob_sha1(b""),
            "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
        );
        assert_eq!(
            git_blob_sha1(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        let big = vec![b'a'; 1000];
        assert_eq!(git_blob_sha1(&big).len(), 40);
    }

    #[test]
    fn declarations() {
        let text = json!("a\n  ## state_writer: \"publisher\"  \nstate_writer: true\nstate_writer: truex\n# state_writer:false\r\nstate_writer:false");
        assert_eq!(
            parse_state_writer_declarations(&text).unwrap(),
            ["publisher", "true", "false"]
        );
        assert_eq!(
            parse_review_subject_declarations(&json!(
                " review-subject: none\nreview-subject:  bundle \nreview-subject: bundles"
            ))
            .unwrap(),
            ["none", "bundle"]
        );
        assert_eq!(
            parse_state_writer_declarations(&json!(5))
                .unwrap_err()
                .message(),
            "expected string or bytes-like object, got 'int'"
        );
    }

    #[test]
    fn census_and_candidates() {
        let census = json!([{"path": "scripts/a/__init__.py"}, {"path": "scripts/b/c.py"}, {"path": "x.txt"}]);
        assert_eq!(census_module_names(&census).unwrap(), ["a", "b.c"]);
        assert_eq!(
            module_candidate_paths(&json!("scripts"), &json!("a.b")).unwrap(),
            ["scripts/a/b.py", "scripts/a/b/__init__.py"]
        );
    }
}
