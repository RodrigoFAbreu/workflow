//! The plan-amendment checkpoint anchors (`D-Plan-Amendment-4`, slice 3c-4a): the paired
//! `<!-- CP<n> -->` / `<!-- /CP<n> -->` tags of a plan document, the per-checkpoint content hash
//! and the post-side validation `apply_plan_approval` runs ahead of any reconciliation.
//!
//! Python's `_CHECKPOINT_ANCHOR_RE` (`<!--\s*(/?)CP(\d+[A-Z]?)\s*-->`) is matched by hand over
//! code points (`\s` and `\d` are the `str` classes of `pyfmt::text`); the spans are code-point
//! offsets, as `text[start:end]` slices them. Registries are decoded JSON a hand edit may have
//! broken, so the registry checks raise CPython's own exceptions for a wrong type (D-011).

use serde_json::Value;

use super::raise;
use crate::errors::WorkflowError;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_contains_str, py_get, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{is_decimal, is_space, py_str_value, py_type_name};

/// One matched anchor tag.
struct Tag {
    close: bool,
    id: String,
    /// Code-point offset of the tag's `<`.
    start: usize,
    /// Code-point offset of the first character after the tag.
    end: usize,
}

fn skip_space(cs: &[char], mut i: usize) -> usize {
    while i < cs.len() && is_space(cs[i]) {
        i += 1;
    }
    i
}

/// The match of the anchor pattern at `i`, if any.
fn match_at(cs: &[char], i: usize) -> Option<Tag> {
    if cs.get(i..i + 4)? != ['<', '!', '-', '-'] {
        return None;
    }
    let mut j = skip_space(cs, i + 4);
    let close = cs.get(j) == Some(&'/');
    if close {
        j += 1;
    }
    if cs.get(j..j + 2)? != ['C', 'P'] {
        return None;
    }
    j += 2;
    let digits_from = j;
    while j < cs.len() && is_decimal(cs[j]) {
        j += 1;
    }
    if j == digits_from {
        return None;
    }
    if j < cs.len() && cs[j].is_ascii_uppercase() {
        j += 1;
    }
    let id_end = j;
    j = skip_space(cs, j);
    if cs.get(j..j + 3)? != ['-', '-', '>'] {
        return None;
    }
    Some(Tag {
        close,
        id: format!("CP{}", cs[digits_from..id_end].iter().collect::<String>()),
        start: i,
        end: j + 3,
    })
}

/// `_CHECKPOINT_ANCHOR_RE.finditer(text)`: non-overlapping matches, left to right.
fn finditer(cs: &[char]) -> Vec<Tag> {
    let mut tags = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        match match_at(cs, i) {
            Some(tag) => {
                i = tag.end;
                tags.push(tag);
            }
            None => i += 1,
        }
    }
    tags
}

/// `{checkpoint_id: [(content_start, content_end), ...]}` in the order each id first closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnchorSpans(pub Vec<(String, Vec<(usize, usize)>)>);

impl AnchorSpans {
    pub fn get(&self, id: &str) -> Option<&Vec<(usize, usize)>> {
        self.0.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    /// The dict the parity frame shows: id to a list of `[start, end]` pairs.
    pub fn to_value(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (id, spans) in &self.0 {
            map.insert(
                id.clone(),
                Value::Array(
                    spans
                        .iter()
                        .map(|(a, b)| Value::Array(vec![Value::from(*a), Value::from(*b)]))
                        .collect(),
                ),
            );
        }
        Value::Object(map)
    }
}

/// `checkpoint_id_supports_anchor(checkpoint_id)` (line 4558): the id has the shape
/// `CP<digits>[A-Z]?` and nothing after it (`\Z`, not `$`). `re.match` of a value that is not a
/// `str` is `TypeError`.
pub fn checkpoint_id_supports_anchor(checkpoint_id: &Value) -> Result<bool, WorkflowError> {
    let Value::String(text) = checkpoint_id else {
        return Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(checkpoint_id)
            ),
        ));
    };
    let cs: Vec<char> = text.chars().collect();
    if cs.get(..2) != Some(&['C', 'P']) {
        return Ok(false);
    }
    let mut j = 2;
    while j < cs.len() && is_decimal(cs[j]) {
        j += 1;
    }
    if j == 2 {
        return Ok(false);
    }
    if j < cs.len() && cs[j].is_ascii_uppercase() {
        j += 1;
    }
    Ok(j == cs.len())
}

/// `parse_checkpoint_anchor_spans(text, *, strict=True)` (line 4579): the content between each
/// matched pair of tags, per id, in document order. A malformed tag (a nested open, an orphan
/// close, an unterminated open) is `AmendmentAnchorMalformedError` when `strict`, and otherwise
/// drops that id from the result.
pub fn parse_checkpoint_anchor_spans(
    text: &str,
    strict: bool,
) -> Result<AnchorSpans, WorkflowError> {
    let cs: Vec<char> = text.chars().collect();
    let mut spans = AnchorSpans::default();
    // `open_at` is a dict: insertion order, an id re-inserted after a close goes last
    let mut open_at: Vec<(String, usize)> = Vec::new();
    let mut malformed: Vec<String> = Vec::new();
    for tag in finditer(&cs) {
        let id = tag.id;
        if !tag.close {
            if open_at.iter().any(|(k, _)| *k == id) {
                if strict {
                    return Err(raise(
                        "AmendmentAnchorMalformedError",
                        format!(
                            "{id}: nested <!-- {id} --> tag (an earlier span for this id is \
                             still open)"
                        ),
                    ));
                }
                malformed.push(id);
                continue;
            }
            open_at.push((id, tag.end));
        } else {
            let Some(at) = open_at.iter().position(|(k, _)| *k == id) else {
                if strict {
                    return Err(raise(
                        "AmendmentAnchorMalformedError",
                        format!("{id}: <!-- /{id} --> with no preceding matching <!-- {id} -->"),
                    ));
                }
                malformed.push(id);
                continue;
            };
            let (_, start) = open_at.remove(at);
            match spans.0.iter_mut().find(|(k, _)| *k == id) {
                Some((_, list)) => list.push((start, tag.start)),
                None => spans.0.push((id, vec![(start, tag.start)])),
            }
        }
    }
    for (id, _) in &open_at {
        if strict {
            return Err(raise(
                "AmendmentAnchorMalformedError",
                format!(
                    "{id}: <!-- {id} --> with no matching <!-- /{id} --> before end of document"
                ),
            ));
        }
        malformed.push(id.clone());
    }
    spans.0.retain(|(k, _)| !malformed.contains(k));
    Ok(spans)
}

/// `checkpoint_content_hash(text, checkpoint_id, *, strict=False)` (line 4651): the SHA-256 of
/// the concatenated spans of one id, `None` when the id has no well-formed span. The id is any
/// decoded value (`spans.get` hashes it).
pub fn checkpoint_content_hash(
    text: &str,
    checkpoint_id: &Value,
    strict: bool,
) -> Result<Option<String>, WorkflowError> {
    let spans = parse_checkpoint_anchor_spans(text, strict)?;
    let PyKey::Str(id) = py_key(checkpoint_id, Hashing::DictKey)? else {
        return Ok(None);
    };
    let Some(ranges) = spans.get(&id).filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    let cs: Vec<char> = text.chars().collect();
    let content: String = ranges.iter().flat_map(|(a, b)| cs[*a..*b].iter()).collect();
    Ok(Some(sha256_hex(content.as_bytes())))
}

/// `post_registry.get("checkpoints", [])`.
pub(crate) fn checkpoints_or_empty(registry: &Value) -> Result<Value, WorkflowError> {
    Ok(py_get(registry, "checkpoints")?
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new())))
}

/// `validate_post_anchor_coverage(post_plan_text, post_registry)` (line 4666): every checkpoint
/// of the amended registry has a well-formed anchor pair in the plan text (a malformed tag
/// anywhere is refused first); an id that can never carry an anchor is
/// `AmendmentCheckpointIdShapeError`, a missing one `AmendmentAnchorCoverageError`.
pub fn validate_post_anchor_coverage(
    post_plan_text: &str,
    post_registry: &Value,
) -> Result<(), WorkflowError> {
    let spans = parse_checkpoint_anchor_spans(post_plan_text, true)?;
    for entry in py_iter(&checkpoints_or_empty(post_registry)?)? {
        let checkpoint_id = py_subscript(&entry, "id")?;
        if !checkpoint_id_supports_anchor(checkpoint_id)? {
            let id = py_str_value(checkpoint_id);
            return Err(raise(
                "AmendmentCheckpointIdShapeError",
                format!(
                    "{id} is not of the shape 'CP<digits>[A-Z]?' -- the plan-amendment anchor \
                     grammar (D-Plan-Amendment-4) can never be satisfied for this id no matter \
                     what the amended plan document says; rename it via another \
                     /milestone-plan round"
                ),
            ));
        }
        let id = checkpoint_id.as_str().expect("the shape check passed");
        if spans.get(id).is_none_or(Vec::is_empty) {
            return Err(raise(
                "AmendmentAnchorCoverageError",
                format!(
                    "{id} has no well-formed anchor pair in the plan document being approved \
                     -- every registry checkpoint id must have at least one"
                ),
            ));
        }
    }
    Ok(())
}

/// `_assert_post_registry_well_formed(work_item_id, post_registry)` (line 4705): the two
/// `AmendmentPostRegistryMalformedError` checks ahead of the anchor coverage.
pub fn assert_post_registry_well_formed(
    work_item_id: &str,
    post_registry: &Value,
) -> Result<(), WorkflowError> {
    if !py_contains_str(post_registry, "checkpoints")? {
        return Err(raise(
            "AmendmentPostRegistryMalformedError",
            format!(
                "{work_item_id}'s post_registry has no 'checkpoints' key -- cannot validate \
                 anchor coverage or topological order for this amendment"
            ),
        ));
    }
    let mut missing_id_indices: Vec<String> = Vec::new();
    for (i, entry) in py_iter(&checkpoints_or_empty(post_registry)?)?
        .iter()
        .enumerate()
    {
        if !py_contains_str(entry, "id")? {
            missing_id_indices.push(i.to_string());
        }
    }
    if !missing_id_indices.is_empty() {
        return Err(raise(
            "AmendmentPostRegistryMalformedError",
            format!(
                "{work_item_id}'s post_registry has checkpoint entries with no 'id' key at \
                 index/indices [{}] -- cannot validate anchor coverage or topological order for \
                 this amendment",
                missing_id_indices.join(", ")
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spans(text: &str, strict: bool) -> Result<Value, String> {
        parse_checkpoint_anchor_spans(text, strict)
            .map(|s| s.to_value())
            .map_err(|e| e.frame_text())
    }

    #[test]
    fn pairs_are_found_in_document_order() {
        let text = "a<!-- CP1 -->xy<!-- /CP1 -->b<!--CP1-->z<!--/CP1-->";
        assert_eq!(spans(text, true), Ok(json!({"CP1": [[13, 15], [39, 40]]})));
    }

    #[test]
    fn the_tag_grammar_is_exact() {
        // a letter suffix, Unicode digits and whitespace, nothing else
        let text = "<!--\u{3000}CP4B\u{2003}--> x <!-- /CP4B -->";
        assert_eq!(spans(text, true), Ok(json!({"CP4B": [[13, 16]]})));
        assert_eq!(
            spans("<!-- CP\u{661}\u{662} --><!-- /CP\u{661}\u{662} -->", true),
            Ok(json!({"CP\u{661}\u{662}": [[13, 13]]}))
        );
        // none of these is a tag
        for text in [
            "<!-- cp1 -->",
            "<!-- CP -->",
            "<!-- CP1b -->",
            "<!-- CP1AB -->",
            "<!-- CP1 --",
        ] {
            assert_eq!(spans(text, true), Ok(json!({})), "{text}");
        }
    }

    #[test]
    fn malformed_tags_refuse_strictly_and_vanish_otherwise() {
        assert_eq!(
            spans("<!-- CP1 --><!-- CP1 -->", true),
            Err(
                "AmendmentAnchorMalformedError: CP1: nested <!-- CP1 --> tag (an earlier span \
                 for this id is still open)"
                    .to_owned()
            )
        );
        assert_eq!(
            spans("<!-- /CP2 -->", true),
            Err(
                "AmendmentAnchorMalformedError: CP2: <!-- /CP2 --> with no preceding matching \
                 <!-- CP2 -->"
                    .to_owned()
            )
        );
        assert_eq!(
            spans("<!-- CP3 -->", true),
            Err(
                "AmendmentAnchorMalformedError: CP3: <!-- CP3 --> with no matching <!-- /CP3 \
                 --> before end of document"
                    .to_owned()
            )
        );
        // non-strict: the malformed id is simply absent, the sound one stays
        assert_eq!(
            spans(
                "<!-- CP1 -->a<!-- /CP1 --><!-- CP2 --><!-- CP2 --><!-- /CP2 -->",
                false
            ),
            Ok(json!({"CP1": [[12, 13]]}))
        );
    }

    #[test]
    fn the_hash_joins_the_spans() {
        let h = |t: &str, id: Value| checkpoint_content_hash(t, &id, false).unwrap();
        let joined = h(
            "<!-- CP1 -->a<!-- /CP1 -->x<!-- CP1 -->b<!-- /CP1 -->",
            json!("CP1"),
        );
        assert_eq!(joined, Some(sha256_hex(b"ab")));
        assert_eq!(h("nothing", json!("CP1")), None);
        assert_eq!(h("<!-- CP1 -->a<!-- /CP1 -->", json!(1)), None);
        assert_eq!(
            checkpoint_content_hash("", &json!([]), false)
                .unwrap_err()
                .frame_text(),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    #[test]
    fn the_id_shape_is_matched_to_the_end() {
        let ok = |v: Value| checkpoint_id_supports_anchor(&v).unwrap();
        assert!(ok(json!("CP1")) && ok(json!("CP12B")));
        assert!(
            !ok(json!("CP1\n")) && !ok(json!("CP1b")) && !ok(json!("CP")) && !ok(json!("WF4a-i"))
        );
        assert_eq!(
            checkpoint_id_supports_anchor(&json!(1))
                .unwrap_err()
                .frame_text(),
            "TypeError: expected string or bytes-like object, got 'int'"
        );
    }

    #[test]
    fn coverage_and_well_formedness() {
        let reg = json!({"checkpoints": [{"id": "CP1"}, {"id": "CP2"}]});
        assert_eq!(
            validate_post_anchor_coverage("<!-- CP1 -->a<!-- /CP1 -->", &reg)
                .unwrap_err()
                .frame_text(),
            "AmendmentAnchorCoverageError: CP2 has no well-formed anchor pair in the plan \
             document being approved -- every registry checkpoint id must have at least one"
        );
        assert_eq!(
            assert_post_registry_well_formed(
                "wi",
                &json!({"checkpoints": [{"id": 1}, {}, {"x": 1}]})
            )
            .unwrap_err()
            .frame_text(),
            "AmendmentPostRegistryMalformedError: wi's post_registry has checkpoint entries with \
             no 'id' key at index/indices [1, 2] -- cannot validate anchor coverage or \
             topological order for this amendment"
        );
    }
}
