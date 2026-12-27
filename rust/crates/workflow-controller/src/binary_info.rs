//! What a built program says about itself: its version, its commit and its generation, as one block
//! of bytes inside the file.
//!
//! The program reads its own block, and `handoff::detect` that of a file it never runs. The block
//! is [`FRONT`], [`BACK`], eight decimal digits with the length of the text, and the text, a JSON
//! object with [`build info`](crate::buildinfo) under `build` and the number under `generation`.
//! What searches for a block holds the second half of the marker backwards, so that the whole
//! marker stands nowhere else in a program.
//!
//! The block is made at compile time from the variables `WORKFLOW_CONTROLLER_VERSION`, `_COMMIT`,
//! `_DIRTY` (`false` for a clean checkout) and `_RELEASE_TAG`. Without them the version is
//! `unknown`, the origin of the source is unknown, and a commit without `_DIRTY` counts as changed.

use workflow_core::errors::WorkflowError;

use crate::buildinfo::validate_build_info;
use crate::identity::UNKNOWN_VERSION;
use crate::value::{loads, Value};
use crate::version::value_error;

/// The generation of this Controller, as in Python's `GENERATION.json`: which Controllers may go on
/// with each other's jobs.
pub const GENERATION: &str = "1";

const FRONT: &str = "\u{1}workflow-controller";
const BACK: &str = ":build-information\u{2}";
/// [`BACK`], last byte first.
const BACK_REVERSED: &str = "\u{2}noitamrofni-dliub:";
const DIGITS: usize = 8;
const HEAD: usize = FRONT.len() + BACK.len() + DIGITS;

const PARTS: usize = 15;

/// What the build gives, each `None` when it does not say.
#[derive(Clone, Copy, Debug)]
pub struct Given {
    pub version: Option<&'static str>,
    pub commit: Option<&'static str>,
    pub dirty: Option<&'static str>,
    pub release_tag: Option<&'static str>,
}

/// The variables of this build.
pub const THIS_BUILD: Given = Given {
    version: option_env!("WORKFLOW_CONTROLLER_VERSION"),
    commit: option_env!("WORKFLOW_CONTROLLER_COMMIT"),
    dirty: option_env!("WORKFLOW_CONTROLLER_DIRTY"),
    release_tag: option_env!("WORKFLOW_CONTROLLER_RELEASE_TAG"),
};

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut at = 0;
    while at < a.len() && at < b.len() && a[at] == b[at] {
        at += 1;
    }
    at == a.len() && at == b.len()
}

/// Text that needs no escape in JSON.
const fn is_plain(text: &str) -> bool {
    let text = text.as_bytes();
    let mut at = 0;
    while at < text.len() {
        if !matches!(text[at], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'-' | b'+') {
            return false;
        }
        at += 1;
    }
    !text.is_empty()
}

impl Given {
    /// The text in pieces. A value that cannot stand in it, and a release without a version, a
    /// commit or a clean checkout, end the build.
    const fn parts(self) -> [&'static str; PARTS] {
        let version = match self.version {
            Some(version) => version,
            None => UNKNOWN_VERSION,
        };
        assert!(
            is_plain(version),
            "WORKFLOW_CONTROLLER_VERSION is not plain"
        );
        let (open, commit, close, dirty) = match (self.commit, self.dirty) {
            (None, _) => ("", "null", "", "null"),
            (Some(commit), dirty) => {
                assert!(is_plain(commit), "WORKFLOW_CONTROLLER_COMMIT is not plain");
                let clean = matches!(dirty, Some(dirty) if same(dirty, "false"));
                ("\"", commit, "\"", if clean { "false" } else { "true" })
            }
        };
        let (origin, tag, end) = match self.release_tag {
            None => ("local\",\"release_tag\":", "null", ""),
            Some(tag) => {
                assert!(
                    is_plain(tag),
                    "WORKFLOW_CONTROLLER_RELEASE_TAG is not plain"
                );
                assert!(
                    self.version.is_some() && same(dirty, "false"),
                    "a release has a version, a commit and no changes"
                );
                ("release\",\"release_tag\":\"", tag, "\"")
            }
        };
        [
            "{\"build\":{\"schema_version\":1,\"name\":\"workflow-controller\",\"version\":\"",
            version,
            "\",\"source_commit\":",
            open,
            commit,
            close,
            ",\"source_dirty\":",
            dirty,
            ",\"package_digest\":null,\"build_origin\":\"",
            origin,
            tag,
            end,
            "},\"generation\":",
            GENERATION,
            "}",
        ]
    }

    const fn text_length(self) -> usize {
        let parts = self.parts();
        let (mut length, mut at) = (0, 0);
        while at < PARTS {
            length += parts[at].len();
            at += 1;
        }
        length
    }

    /// The size of the block.
    pub const fn size(self) -> usize {
        HEAD + self.text_length()
    }

    /// The block, of [`size`](Self::size) bytes.
    pub const fn block<const SIZE: usize>(self) -> [u8; SIZE] {
        let mut out = [0; SIZE];
        let mut filled = put(&mut out, 0, FRONT);
        filled = put(&mut out, filled, BACK);
        let mut rest = self.text_length();
        let mut digit = DIGITS;
        while digit > 0 {
            digit -= 1;
            out[filled + digit] = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        filled += DIGITS;
        let parts = self.parts();
        let mut at = 0;
        while at < PARTS {
            filled = put(&mut out, filled, parts[at]);
            at += 1;
        }
        assert!(filled == SIZE);
        out
    }
}

const fn put(out: &mut [u8], from: usize, text: &str) -> usize {
    let text = text.as_bytes();
    let mut at = 0;
    while at < text.len() {
        out[from + at] = text[at];
        at += 1;
    }
    from + text.len()
}

/// Puts the block of `$given` into the program that uses this, once, as the static `BLOCK`.
#[macro_export]
macro_rules! embed_build_information {
    ($given:expr) => {
        #[used]
        static BLOCK: [u8; $crate::binary_info::Given::size($given)] =
            $crate::binary_info::Given::block($given);
    };
}

/// The checked content of a block.
#[derive(Clone, Debug, PartialEq)]
pub struct BinaryInfo {
    pub version: String,
    /// The fields of a package's build info. `package_digest` is `None`: a file cannot hold its own
    /// digest.
    pub build: Vec<(String, Value)>,
    pub generation: Value,
}

/// Where each whole marker in `bytes` ends.
fn markers(bytes: &[u8]) -> Vec<usize> {
    let front = FRONT.as_bytes();
    let is_back = |bytes: &[u8]| {
        let found = bytes.iter().take(BACK_REVERSED.len());
        found.rev().eq(BACK_REVERSED.as_bytes())
    };
    let mut found = Vec::new();
    let mut from = 0;
    // The first byte is rare in a program, which keeps the search short.
    while let Some(at) = bytes[from..].iter().position(|byte| *byte == front[0]) {
        let after = from + at + front.len();
        if bytes[from + at..].starts_with(front) && is_back(&bytes[after..]) {
            found.push(after + BACK_REVERSED.len());
        }
        from += at + 1;
    }
    found
}

/// The block in the bytes of a program: a `ValueError` when there is not exactly one, or when what
/// it says breaks the rules of build info.
pub fn find(bytes: &[u8]) -> Result<BinaryInfo, WorkflowError> {
    let [at] = markers(bytes)[..] else {
        let count = markers(bytes).len();
        return Err(value_error(format!(
            "it holds {count} blocks of build information, not one"
        )));
    };
    let text = || {
        let digits = std::str::from_utf8(bytes.get(at..at + DIGITS)?).ok()?;
        let length: usize = digits.parse().ok()?;
        let from = at + DIGITS;
        std::str::from_utf8(bytes.get(from..from.checked_add(length)?)?).ok()
    };
    let Some(text) = text() else {
        return Err(value_error("its build information is cut short"));
    };
    let block = loads(text).map_err(|error| WorkflowError::from_loads_error(&error))?;
    check(&block)
}

fn check(block: &Value) -> Result<BinaryInfo, WorkflowError> {
    let generation = match block.get("generation") {
        Some(generation @ Value::Int(_)) => generation.clone(),
        _ => return Err(value_error("its build information has no generation")),
    };
    let Some(Value::Dict(build)) = block.get("build") else {
        return Err(value_error("its build information has no build"));
    };
    let field = |name: &str| build.iter().find(|(key, _)| key == name).map(|(_, v)| v);
    let Some(Value::Str(version)) = field("version") else {
        return Err(value_error("its build information has no version"));
    };
    if !matches!(field("package_digest"), Some(Value::None)) {
        return Err(value_error("its build information has a package digest"));
    }
    // The rules of a package, but for the two fields that a program cannot fill.
    let is_unknown = version == UNKNOWN_VERSION;
    let compared = if is_unknown { "0.0.0" } else { version };
    let as_package = build.iter().map(|(name, value)| {
        let value = match name.as_str() {
            "version" => Value::Str(compared.to_owned()),
            "package_digest" => Value::Str("0".repeat(64)),
            _ => value.clone(),
        };
        (name.clone(), value)
    });
    let checked = validate_build_info(&Value::Dict(as_package.collect()), compared)?;
    if is_unknown && checked.release_tag.is_some() {
        return Err(value_error(
            "its build information is a release without a version",
        ));
    }
    Ok(BinaryInfo {
        version: version.clone(),
        build: build.clone(),
        generation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: Given = Given {
        version: None,
        commit: None,
        dirty: None,
        release_tag: None,
    };
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const RELEASE: Given = Given {
        version: Some("2.3.4"),
        commit: Some(COMMIT),
        dirty: Some("false"),
        release_tag: Some("v2.3.4"),
    };
    const NOT_SAID: Given = Given {
        dirty: None,
        release_tag: None,
        ..RELEASE
    };

    fn field(info: &BinaryInfo, name: &str) -> Value {
        let found = info.build.iter().find(|(key, _)| key == name);
        found.unwrap().1.clone()
    }

    #[test]
    fn a_block_says_what_the_build_gave() {
        const BLOCK: [u8; RELEASE.size()] = RELEASE.block();
        let info = find(&[b"front".as_slice(), &BLOCK, b"back"].concat()).unwrap();
        assert_eq!(info.version, "2.3.4");
        assert_eq!(info.generation, Value::Int(GENERATION.to_owned()));
        assert_eq!(field(&info, "source_commit"), Value::Str(COMMIT.to_owned()));
        assert_eq!(field(&info, "source_dirty"), Value::Bool(false));
        assert_eq!(field(&info, "release_tag"), Value::Str("v2.3.4".to_owned()));
        assert_eq!(field(&info, "package_digest"), Value::None);
    }

    #[test]
    fn a_build_that_says_nothing_claims_nothing() {
        const BLOCK: [u8; NOTHING.size()] = NOTHING.block();
        let info = find(&BLOCK).unwrap();
        assert_eq!(info.version, UNKNOWN_VERSION);
        for name in ["source_commit", "source_dirty", "release_tag"] {
            assert_eq!(field(&info, name), Value::None, "{name}");
        }
    }

    #[test]
    fn a_commit_without_a_word_on_changes_counts_as_changed() {
        const BLOCK: [u8; NOT_SAID.size()] = NOT_SAID.block();
        let info = find(&BLOCK).unwrap();
        assert_eq!(field(&info, "source_dirty"), Value::Bool(true));
        assert_eq!(field(&info, "build_origin"), Value::Str("local".to_owned()));
    }

    #[test]
    fn anything_but_one_whole_block_is_refused() {
        const BLOCK: [u8; RELEASE.size()] = RELEASE.block();
        let refusal = |bytes: &[u8]| find(bytes).unwrap_err().message().to_owned();
        assert!(refusal(b"no program").contains("holds 0 blocks"));
        assert!(refusal(&[BLOCK, BLOCK].concat()).contains("holds 2 blocks"));
        for end in [BLOCK.len() - 1, HEAD, HEAD - 1, HEAD - DIGITS] {
            assert!(refusal(&BLOCK[..end]).contains("cut short"), "{end}");
        }
        let mut other = BLOCK.to_vec();
        let at = other.windows(6).position(|w| w == b"v2.3.4").unwrap();
        other[at + 1] = b'9';
        assert!(refusal(&other).contains("release_tag"));
    }
}
