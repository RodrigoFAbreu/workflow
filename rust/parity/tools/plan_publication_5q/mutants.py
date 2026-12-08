"""(name, file, old, new) mutants of the slice 5q Rust sources: one text substitution each; the old text
must occur exactly once in the file. `group(name, file)` names the infixes of the case ids that exercise
a mutant (the `publish_plan_revision` cases for the terminal check, the version and the `"1"` branch;
every case otherwise), against which it is run first."""
D = "rust/crates/workflow-core/src/"
PP = D + "pure_state/plan_publication.rs"
PRB = D + "pure_state/plan_review_binding.rs"
OP = D + "pure_state_ops15.rs"
RS = D + "pure_state/review_stages.rs"
PREFIX_CASES = {"term": ["ps5q-publish-"], "ver": ["ps5q-publish-"], "v1": ["ps5q-publish-"]}


def group(name, rel):
    return PREFIX_CASES.get(name.split("-", 1)[0], [""])


TERM = "    if in_frozenset(get(work_item, \"phase\")?, c::TERMINAL_PHASES)? {"
TERM_PHASE = "get(work_item, \"phase\")?.as_str()"
TWO = "    if in_frozenset(governing_version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {"
ONE = "    if governing_version.as_str() != Some(\"1\") {"
V1_NOOP = ("    if py_eq(get(work_item, \"plan_revision\")?, plan_revision)\n"
           "        && get(work_item, \"phase\")?.as_str() == Some(ONE_TARGET_PHASE)\n    {")
V1_WRITES = ("    set_item(new_work_item, \"plan_revision\", plan_revision.clone())?;\n"
             "    set_item(new_work_item, \"phase\", Value::from(ONE_TARGET_PHASE))?;\n")
STAGE = "    assert_plan_stage_non_ready_phase(work_item, work_item_id, \"publish a plan revision\")?;\n"
ID = "        .is_some_and(|id| hex_match_dollar(id, 64))\n"
FOR_WRITE = "    let record = plan_review_binding_for_write(work_item, work_item_id)?;\n"
NOT_CONSUMED = ("    assert_not_consumed(\n        work_item,\n        &record,\n        work_item_id,\n"
                "        review_content_id,\n        plan_revision,\n    )?;\n")
TS_NOOP_MIRROR = "    if py_eq(get(work_item, \"plan_revision\")?, plan_revision)\n        && !record.is_null()\n"
TS_NOOP_STATUS = "        && record[\"status\"].as_str() == Some(c::PLAN_REVIEW_BINDING_PUBLISHED)\n"
TS_NOOP_PUBLISHED = "        && py_eq(&record[\"published\"], &published)\n"
TS_WRITES = ("    set_item(new_work_item, \"plan_revision\", plan_revision.clone())?;\n"
             "    set_item(new_work_item, \"plan_review_binding\", Value::Object(binding))?;\n")
PUB_BUILD = ("    let mut published = Map::new();\n"
             "    published.insert(\"review_content_id\".to_owned(), review_content_id.clone());\n"
             "    published.insert(\"plan_revision\".to_owned(), plan_revision.clone());\n"
             "    let published = Value::Object(published);\n")
TS_NOOP_BLOCK = ("    // `record` is shape-checked (`_validate_plan_review_binding`): a dict holding exactly the\n"
                 "    // binding's keys, so its subscripts cannot fail.\n"
                 "    if py_eq(get(work_item, \"plan_revision\")?, plan_revision)\n        && !record.is_null()\n"
                 "        && record[\"status\"].as_str() == Some(c::PLAN_REVIEW_BINDING_PUBLISHED)\n"
                 "        && py_eq(&record[\"published\"], &published)\n    {\n"
                 "        return Ok(Cow::Borrowed(state));\n    }\n")
CONSUMED_CARRY = "        record[\"consumed\"].clone()\n"
PUB_ID = "    published.insert(\"review_content_id\".to_owned(), review_content_id.clone());\n"
PUB_REV = "    published.insert(\"plan_revision\".to_owned(), plan_revision.clone());\n"
BIND_CONSUMED = "    binding.insert(\"consumed\".to_owned(), consumed);\n"
BIND_PUBLISHED = "    binding.insert(\"published\".to_owned(), published);\n"
BIND_BOUND = "    binding.insert(\"bound\".to_owned(), Value::Null);\n"
BIND_AT = "    binding.insert(\"at\".to_owned(), Value::from(now));\n"
BUMP_TS = "    set_item(new_work_item, \"plan_review_binding\", Value::Object(binding))?;\n    bump(new_work_item, now)?;"
BUMP_V1 = "    set_item(new_work_item, \"phase\", Value::from(ONE_TARGET_PHASE))?;\n    bump(new_work_item, now)?;"
PH = "get(work_item, \"phase\")?"


def idm(expr):
    return "        .is_some_and(|id| " + expr + ")\n"


COERCE = "match plan_revision { Value::Bool(b) => Value::from(u8::from(*b)), v => v.clone() }"
M = [
 # --- publish_plan_revision: the terminal check
 ("term-dropped", PP, TERM, "    if false {"),
 ("term-unhashed", PP, TERM, "    if super::validate_leaf::in_tuple(get(work_item, \"phase\")?, c::TERMINAL_PHASES) {"),
 ("term-case-folded", PP, TERM, TERM[:-2] + " || " + TERM_PHASE + ".is_some_and(|p| p.eq_ignore_ascii_case(\"MILESTONE_COMPLETE\")) {"),
 ("term-trimmed", PP, TERM, TERM[:-2] + " || " + TERM_PHASE + ".is_some_and(|p| p.trim() == \"MILESTONE_COMPLETE\") {"),
 ("term-prefix", PP, TERM, TERM[:-2] + " || " + TERM_PHASE + ".is_some_and(|p| p.starts_with(\"MILESTONE_COMPLETE\")) {"),
 ("term-truncated", PP, TERM, TERM[:-2] + " || " + TERM_PHASE + ".is_some_and(|p| \"MILESTONE_COMPLETE\".starts_with(p) && !p.is_empty()) {"),
 ("term-only-v1", PP, TERM, "    if get(work_item, \"governing_workflow_version\")?.as_str() == Some(\"1\") && in_frozenset(get(work_item, \"phase\")?, c::TERMINAL_PHASES)? {"),
 ("term-message-phase-str", PP, "                py_repr_value(get(work_item, \"phase\")?)\n",
  "                crate::pyfmt::py_str_value(get(work_item, \"phase\")?)\n"),
 ("term-message-id-str", PP, "                py_repr_str(work_item_id),\n                py_repr_value(get(work_item, \"phase\")?)\n",
  "                work_item_id,\n                py_repr_value(get(work_item, \"phase\")?)\n"),
 ("term-class", PP, "            \"TerminalPlanRevisionPublicationError\",", "            \"PlanReviewPhaseNotPlanStageError\","),
 # --- the version
 ("ver-two-stage-unhashed", PP, TWO, "    if super::validate_leaf::in_tuple(governing_version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS) {"),
 ("ver-two-stage-trimmed", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| [\"2.1\", \"2.2\"].contains(&v.trim())) {"),
 ("ver-two-stage-prefix", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| v.starts_with(\"2.\")) {"),
 ("ver-two-stage-only-22", PP, TWO, "    if in_frozenset(governing_version, &[\"2.2\"])? {"),
 ("ver-two-stage-numeric", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| v.replace(['_', ',', '-'], \".\") == \"2.2\") {"),
 ("ver-two-stage-int-standin", PP, TWO, TWO[:-2] + " || py_eq(governing_version, &Value::from(22)) || py_eq(governing_version, &Value::from(2)) {"),
 ("ver-one-int-standin", PP, ONE, "    if governing_version.as_str() != Some(\"1\") && !py_eq(governing_version, &Value::from(1)) {"),
 ("ver-one-trimmed", PP, ONE, "    if governing_version.as_str().map(str::trim) != Some(\"1\") {"),
 ("ver-one-prefix", PP, ONE, "    if !governing_version.as_str().is_some_and(|v| v.starts_with('1')) {"),
 ("ver-one-none-default", PP, ONE, "    if governing_version.as_str() != Some(\"1\") && !governing_version.is_null() {"),
 ("ver-one-falsy-default", PP, ONE, "    if governing_version.as_str() != Some(\"1\") && crate::pyfmt::py_truthy(governing_version) {"),
 ("ver-one-dropped", PP, ONE, "    if false {"),
 ("ver-message-version-str", PP, "                py_repr_value(governing_version),\n",
  "                crate::pyfmt::py_str_value(governing_version),\n"),
 ("ver-message-unsorted-reversed", PP, "                repr_sorted(c::TWO_STAGE_PLAN_REVIEW_VERSIONS)\n",
  "                \"['2.2', '2.1']\"\n"),
 ("ver-message-quote", PP, "expected \\\"1\\\" or one of", "expected '1' or one of"),
 # --- the "1" branch
 ("v1-noop-dropped", PP, V1_NOOP, "    if false\n    {"),
 ("v1-noop-strict-eq", PP, V1_NOOP, V1_NOOP.replace("py_eq(get(work_item, \"plan_revision\")?, plan_revision)",
                                                     "get(work_item, \"plan_revision\")? == plan_revision")),
 ("v1-noop-phase-ignored", PP, V1_NOOP, "    if py_eq(get(work_item, \"plan_revision\")?, plan_revision)\n    {"),
 ("v1-noop-revision-ignored", PP, V1_NOOP, "    if get(work_item, \"phase\")?.as_str() == Some(ONE_TARGET_PHASE)\n    {"),
 ("v1-noop-phase-trimmed", PP, V1_NOOP, V1_NOOP.replace("?.as_str() == Some(ONE_TARGET_PHASE)",
                                                         "?.as_str().map(str::trim) == Some(ONE_TARGET_PHASE)")),
 ("v1-noop-phase-case-folded", PP, V1_NOOP, V1_NOOP.replace(
     "?.as_str() == Some(ONE_TARGET_PHASE)", "?.as_str().is_some_and(|p| p.eq_ignore_ascii_case(ONE_TARGET_PHASE))")),
 ("v1-noop-null-mirror-differs", PP, V1_NOOP, V1_NOOP.replace("    if py_eq(", "    if !plan_revision.is_null() && py_eq(")),
 ("v1-noop-revision-str-coerced", PP, V1_NOOP, V1_NOOP.replace(
     "py_eq(get(work_item, \"plan_revision\")?, plan_revision)",
     "(py_eq(get(work_item, \"plan_revision\")?, plan_revision) || crate::pyfmt::py_str_value(get(work_item, \"plan_revision\")?) == crate::pyfmt::py_str_value(plan_revision))")),
 ("v1-phase-not-written", PP, V1_WRITES, "    set_item(new_work_item, \"plan_revision\", plan_revision.clone())?;\n"),
 ("v1-revision-not-written", PP, V1_WRITES, "    set_item(new_work_item, \"phase\", Value::from(ONE_TARGET_PHASE))?;\n"),
 ("v1-writes-swapped", PP, V1_WRITES, "    set_item(new_work_item, \"phase\", Value::from(ONE_TARGET_PHASE))?;\n"
                                     "    set_item(new_work_item, \"plan_revision\", plan_revision.clone())?;\n"),
 ("v1-revision-coerced", PP, V1_WRITES, V1_WRITES.replace("plan_revision.clone()", COERCE)),
 ("v1-no-bump", PP, BUMP_V1, "    set_item(new_work_item, \"phase\", Value::from(ONE_TARGET_PHASE))?;"),
 ("v1-bump-first", PP, V1_WRITES + "    bump(new_work_item, now)?;", "    bump(new_work_item, now)?;\n" + V1_WRITES),
 ("v1-target-phase", PP, "const ONE_TARGET_PHASE: &str = \"AWAITING_EXTERNAL_PLAN_REVIEW\";",
  "const ONE_TARGET_PHASE: &str = \"AWAITING_LOCAL_PLAN_REVIEW\";"),
 # --- the two-stage branch: the plan-stage check and the id
 ("ts-plan-stage-dropped", PP, STAGE, ""),
 ("ts-plan-stage-action-text", PP, "\"publish a plan revision\")?;", "\"publish the plan revision\")?;"),
 ("ts-record-before-id", PP, STAGE, STAGE + "    plan_review_binding_for_write(work_item, work_item_id)?;\n"),
 ("ts-consumed-before-id", PP, STAGE, STAGE + "    {\n        let r = plan_review_binding_for_write(work_item, work_item_id)?;\n"
  "        assert_not_consumed(work_item, &r, work_item_id, review_content_id, plan_revision)?;\n    }\n"),
 ("ts-id-before-plan-stage", PP, STAGE, "    if !review_content_id.is_string() { return Err(WorkflowError::builtin(\"TypeError\", format!(\"publish_plan_revision({}): a TWO_STAGE_PLAN_REVIEW_VERSIONS item requires review_content_id=<the fresh plan-stage id>, got {}\", py_repr_str(work_item_id), py_repr_value(review_content_id))).into()); }\n" + STAGE),
 ("ts-id-check-dropped", PP, ID, "        .is_some_and(|_| true)\n"),
 ("ts-id-fullmatch", PP, ID, "        .is_some_and(|id| crate::fingerprint_manifest::is_hex_lower(id, 64))\n"),
 ("ts-id-case-folded", PP, ID, "        .is_some_and(|id| hex_match_dollar(&id.to_ascii_lowercase(), 64))\n"),
 ("ts-id-trimmed", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.trim(), 64))\n"),
 ("ts-id-trim-end", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.trim_end(), 64))\n"),
 ("ts-id-crlf", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.strip_suffix(\"\\r\\n\").unwrap_or(id), 64))\n"),
 ("ts-id-any-newlines", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.trim_end_matches('\\n'), 64))\n"),
 ("ts-id-leading-newline", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.trim_start_matches('\\n'), 64))\n"),
 ("ts-id-unicode-digits", PP, ID, "        .is_some_and(|id| id.trim_end_matches('\\n').chars().count() == 64 && id.trim_end_matches('\\n').chars().all(|ch| ch.is_numeric() || ('a'..='f').contains(&ch)))\n"),
 ("ts-id-lookalike-letters", PP, ID, "        .is_some_and(|id| hex_match_dollar(&id.replace(['с', 'ｃ'], \"c\"), 64))\n"),
 ("ts-id-prefix-match", PP, ID, "        .is_some_and(|id| id.get(..64).is_some_and(|p| crate::fingerprint_manifest::is_hex_lower(p, 64)))\n"),
 ("ts-id-separators-dropped", PP, ID, "        .is_some_and(|id| hex_match_dollar(&id.replace(['-', ':', ' '], \"\"), 64))\n"),
 ("ts-id-sha256-prefix", PP, ID, "        .is_some_and(|id| hex_match_dollar(id.strip_prefix(\"sha256:\").unwrap_or(id), 64))\n"),
 ("ts-id-length-ge", PP, ID, "        .is_some_and(|id| id.len() >= 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))\n"),
 ("ts-id-int-standin", PP, "    if !review_content_id\n        .as_str()\n" + ID,
  "    if !review_content_id.is_number() && !review_content_id\n        .as_str()\n" + ID),
 ("ts-id-null-ok", PP, "    if !review_content_id\n        .as_str()\n" + ID,
  "    if !review_content_id.is_null() && !review_content_id\n        .as_str()\n" + ID),
 ("ts-id-empty-ok", PP, "    if !review_content_id\n        .as_str()\n" + ID,
  "    if review_content_id.as_str() != Some(\"\") && !review_content_id\n        .as_str()\n" + ID),
 ("ts-id-message-str", PP, "                py_repr_value(review_content_id)\n", "                crate::pyfmt::py_str_value(review_content_id)\n"),
 ("ts-id-class", PP, "        return Err(WorkflowError::builtin(\n            \"TypeError\",", "        return Err(WorkflowError::builtin(\n            \"ValueError\","),
 # --- the record and the consumed check
 ("ts-for-write-unchecked", PP, FOR_WRITE, "    let record = super::review_stages::plan_review_binding_record(work_item, work_item_id)?;\n"),
 ("ts-not-consumed-dropped", PP, NOT_CONSUMED, ""),
 ("ts-not-consumed-null-record", PP, NOT_CONSUMED, NOT_CONSUMED.replace("        &record,\n", "        &Value::Null,\n")),
 ("ts-not-consumed-mirror-revision", PP, NOT_CONSUMED, NOT_CONSUMED.replace("        plan_revision,\n", "        get(work_item, \"plan_revision\")?,\n")),
 ("ts-not-consumed-after-noop", PP, NOT_CONSUMED + PUB_BUILD + TS_NOOP_BLOCK, PUB_BUILD + TS_NOOP_BLOCK + NOT_CONSUMED),
 ("prb-legacy-lt", PRB, "    if py_le(plan_revision, marker)? {", "    if py_lt(plan_revision, marker)? {"),
 ("prb-history-trimmed", PRB, "        if history.iter().any(|h| h == id) {", "        if history.iter().any(|h| h == id.trim_end()) {"),
 # --- the idempotent no-op
 ("ts-noop-dropped", PP, TS_NOOP_MIRROR, "    if false\n        && !record.is_null()\n"),
 ("ts-noop-mirror-ignored", PP, TS_NOOP_MIRROR, "    if !record.is_null()\n"),
 ("ts-noop-mirror-strict", PP, TS_NOOP_MIRROR, "    if get(work_item, \"plan_revision\")? == plan_revision\n        && !record.is_null()\n"),
 ("ts-noop-status-ignored", PP, TS_NOOP_STATUS, ""),
 ("ts-noop-published-ignored", PP, TS_NOOP_PUBLISHED, ""),
 ("ts-noop-published-strict", PP, TS_NOOP_PUBLISHED, "        && record[\"published\"] == published\n"),
 ("ts-noop-published-by-items", PP, TS_NOOP_PUBLISHED,
  "        && record[\"published\"].as_object().map(|m| m.iter().collect::<Vec<_>>()) == published.as_object().map(|m| m.iter().collect::<Vec<_>>())\n"),
 ("ts-noop-published-id-only", PP, TS_NOOP_PUBLISHED,
  "        && py_eq(&record[\"published\"][\"review_content_id\"], review_content_id)\n"),
 ("ts-noop-published-revision-only", PP, TS_NOOP_PUBLISHED,
  "        && py_eq(&record[\"published\"][\"plan_revision\"], plan_revision)\n"),
 ("ts-noop-id-trimmed", PP, TS_NOOP_PUBLISHED,
  "        && record[\"published\"][\"review_content_id\"].as_str().map(str::trim) == review_content_id.as_str().map(str::trim)\n"
  "        && py_eq(&record[\"published\"][\"plan_revision\"], plan_revision)\n"),
 # --- the record written
 ("ts-consumed-not-carried", PP, CONSUMED_CARRY, "        Value::Null\n"),
 ("ts-consumed-carries-published", PP, CONSUMED_CARRY, "        record[\"published\"].clone()\n"),
 ("ts-consumed-carries-record", PP, CONSUMED_CARRY, "        record.clone()\n"),
 ("ts-bound-not-cleared", PP, BIND_BOUND, "    binding.insert(\"bound\".to_owned(), if record.is_null() { Value::Null } else { record[\"bound\"].clone() });\n"),
 ("ts-bound-omitted", PP, BIND_BOUND, ""),
 ("ts-status-consumed", PP, "        Value::from(c::PLAN_REVIEW_BINDING_PUBLISHED),\n", "        Value::from(c::PLAN_REVIEW_BINDING_CONSUMED),\n"),
 ("ts-at-from-record", PP, BIND_AT, "    binding.insert(\"at\".to_owned(), if record.is_null() { Value::from(now) } else { record[\"at\"].clone() });\n"),
 ("ts-at-null", PP, BIND_AT, "    binding.insert(\"at\".to_owned(), Value::Null);\n"),
 ("ts-key-order-consumed-published", PP, BIND_CONSUMED + BIND_PUBLISHED, BIND_PUBLISHED + BIND_CONSUMED),
 ("ts-key-order-bound-first", PP, "    let mut binding = Map::new();\n",
  "    let mut binding = Map::new();\n    binding.insert(\"bound\".to_owned(), Value::Null);\n"),
 ("ts-published-key-order", PP, PUB_ID + PUB_REV, PUB_REV + PUB_ID),
 ("ts-published-revision-mirror", PP, PUB_REV, "    published.insert(\"plan_revision\".to_owned(), get(work_item, \"plan_revision\")?.clone());\n"),
 ("ts-published-revision-coerced", PP, PUB_REV, "    published.insert(\"plan_revision\".to_owned(), " + COERCE + ");\n"),
 ("ts-published-id-trimmed", PP, PUB_ID, "    published.insert(\"review_content_id\".to_owned(), Value::from(review_content_id.as_str().unwrap_or(\"\").trim()));\n"),
 ("ts-revision-not-written", PP, TS_WRITES, "    set_item(new_work_item, \"plan_review_binding\", Value::Object(binding))?;\n"),
 ("ts-revision-coerced", PP, TS_WRITES, TS_WRITES.replace("plan_revision.clone()", COERCE)),
 ("ts-writes-swapped", PP, TS_WRITES, "    set_item(new_work_item, \"plan_review_binding\", Value::Object(binding))?;\n"
                                     "    set_item(new_work_item, \"plan_revision\", plan_revision.clone())?;\n"),
 ("ts-phase-written", PP, BUMP_TS, BUMP_TS + "\n    set_item(new_work_item, \"phase\", Value::from(\"AWAITING_LOCAL_PLAN_REVIEW\"))?;"),
 ("ts-phase-rewritten", PP, BUMP_TS, "    let phase = get(new_work_item, \"phase\")?.clone();\n    set_item(new_work_item, \"phase\", phase)?;\n" + BUMP_TS),
 ("ts-no-bump", PP, BUMP_TS, "    set_item(new_work_item, \"plan_review_binding\", Value::Object(binding))?;"),
 ("ts-bump-first", PP, TS_WRITES + "    bump(new_work_item, now)?;", "    bump(new_work_item, now)?;\n" + TS_WRITES),
 # --- the ops
 ("op-content-id-default-empty", OP, "                c.get(None, \"review_content_id\").unwrap_or(&null),",
  "                c.get(None, \"review_content_id\").unwrap_or(&Value::String(String::new())),"),
 ("op-revision-from-now", OP, "            same_frame(pp::publish_plan_revision(\n                c.value(a0, \"state\")?,\n                c.string(a1, \"work_item_id\")?,\n                c.value(a2, \"plan_revision\")?,",
  "            same_frame(pp::publish_plan_revision(\n                c.value(a0, \"state\")?,\n                c.string(a1, \"work_item_id\")?,\n                c.value(a3, \"now\")?,"),
 ("op-same-inverted", OP, "            let same = matches!(out, Cow::Borrowed(_));", "            let same = matches!(out, Cow::Owned(_));"),
 ("op-publish-routes-two-stage", OP, "            same_frame(pp::publish_plan_revision(\n", "            same_frame(pp::publish_plan_revision_two_stage(\n"),
 ("op-two-stage-routes-publish", OP, "\"_publish_plan_revision_two_stage\" => same_frame(pp::publish_plan_revision_two_stage(",
  "\"_publish_plan_revision_two_stage\" => same_frame(pp::publish_plan_revision("),
 ("op-publish-ordered-alias", OP, "        \"publish_plan_revision\" => {", "        \"publish_plan_revision\" | \"ordered_publish_plan_revision\" => {"),
 # --- near misses a port that adds a normalisation would accept: the terminal phase and the plan-stage
 # phases with the separator swapped or dropped, a lone CR, another line boundary, a look-alike letter
 # or one letter's case; the versions with a prefix, a sign, a zero pad, a patch part, a fullwidth stop
 # or a CR; the review content id with another line boundary, a quote, a `0x` prefix, an invisible
 # character, an underscore or 65 digits and a newline; Python equality between falsy values at the
 # `"1"` idempotence test and at the two-stage one. (`ts-noop-mirror-falsy-equal` changes no output:
 # a shape-checked record holds a plain integer revision of at least 1, so the mirror cannot be falsy
 # where the two-stage test reaches it.)
 ("term-separator", PP, TERM, TERM[:-2] + " || " + PH + ".as_str().is_some_and(|p| p.replace(['-', ' '], \"_\") == \"MILESTONE_COMPLETE\") {"),
 ("v1-noop-falsy-equal", PP, V1_NOOP, V1_NOOP.replace("py_eq(get(work_item, \"plan_revision\")?, plan_revision)",
    "(py_eq(get(work_item, \"plan_revision\")?, plan_revision) || (!crate::pyfmt::py_truthy(get(work_item, \"plan_revision\")?) && !crate::pyfmt::py_truthy(plan_revision)))")),
 ("ts-id-line-boundary", PP, ID, idm("hex_match_dollar(id.strip_suffix(['\\x0b', '\\x0c', '\\x1c', '\\x1d', '\\x1e', '\\u{85}', '\\u{2028}', '\\u{2029}']).unwrap_or(id), 64)")),
 ("ts-id-quoted", PP, ID, idm("hex_match_dollar(id.trim_matches(['\\'', '\"']), 64)")),
 ("ts-id-0x", PP, ID, idm("hex_match_dollar(id.strip_prefix(\"0x\").unwrap_or(id), 64)")),
 ("ver-one-v-prefix", PP, ONE, "    if governing_version.as_str().map(|v| v.strip_prefix('v').unwrap_or(v)) != Some(\"1\") {"),
 ("ver-one-plus", PP, ONE, "    if governing_version.as_str().map(|v| v.strip_prefix('+').unwrap_or(v)) != Some(\"1\") {"),
 ("ver-two-leading-zero", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| matches!(v.trim_start_matches('0'), \"2.1\" | \"2.2\")) {"),
 ("ver-two-patch-zero", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| matches!(v.strip_suffix(\".0\"), Some(\"2.1\" | \"2.2\"))) {"),
 ("ver-two-fullwidth-stop", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| matches!(v.replace('．', \".\").as_str(), \"2.1\" | \"2.2\")) {"),
 ("ver-two-cr", PP, TWO, TWO[:-2] + " || governing_version.as_str().is_some_and(|v| matches!(v.strip_suffix('\\r'), Some(\"2.1\" | \"2.2\"))) {"),
 ("term-no-underscore", PP, TERM, TERM[:-2] + " || " + PH + ".as_str() == Some(\"MILESTONECOMPLETE\") {"),
 ("term-cr", PP, TERM, TERM[:-2] + " || " + PH + ".as_str().is_some_and(|p| p.strip_suffix('\\r') == Some(\"MILESTONE_COMPLETE\")) {"),
 ("term-homoglyph", PP, TERM, TERM[:-2] + " || " + PH + ".as_str().is_some_and(|p| p.replace('Ｍ', \"M\").replace('О', \"O\") == \"MILESTONE_COMPLETE\") {"),
 ("term-one-char-case", PP, TERM, TERM[:-2] + " || " + PH + ".as_str() == Some(\"MILESTONE_COMPLETe\") || " + PH + ".as_str() == Some(\"Milestone_Complete\") {"),
 ("ts-id-invisible", PP, ID, idm("hex_match_dollar(&id.replace(['\\u{feff}', '\\u{200b}'], \"\"), 64)")),
 ("ts-id-underscore", PP, ID, idm("hex_match_dollar(&id.replace('_', \"\"), 64)")),
 ("ts-id-0x-upper", PP, ID, idm("hex_match_dollar(id.strip_prefix(\"0X\").or(id.strip_prefix(\"0x\")).unwrap_or(id), 64)")),
 ("ts-id-64-of-65-nl", PP, ID, idm("(hex_match_dollar(id, 64) || id.strip_suffix('\\n').is_some_and(|s| hex_match_dollar(s, 65)))")),
 ("ts-noop-mirror-falsy-equal", PP, TS_NOOP_MIRROR, "    if (py_eq(get(work_item, \"plan_revision\")?, plan_revision) || (!crate::pyfmt::py_truthy(get(work_item, \"plan_revision\")?) && !crate::pyfmt::py_truthy(plan_revision)))\n        && !record.is_null()\n"),
 ("v1-noop-zero-false-differ", PP, V1_NOOP, V1_NOOP.replace("    if py_eq(", "    if !(plan_revision.is_boolean() && get(work_item, \"plan_revision\")?.is_number() && !crate::pyfmt::py_truthy(plan_revision)) && py_eq(")),
 ("v1-noop-nested-bool-strict", PP, V1_NOOP, V1_NOOP.replace("    if py_eq(", "    if !(plan_revision.is_array() && get(work_item, \"plan_revision\")? != plan_revision) && py_eq(")),
 ("rs-nonready-separator", RS, "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {",
    "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? || phase.as_str().is_some_and(|p| matches!(p.replace(['-', ' '], \"_\").as_str(), \"REVISING_PLAN\" | \"AMENDING_PLAN\")) {"),
 ("rs-nonready-cr", RS, "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {",
    "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? || phase.as_str().is_some_and(|p| matches!(p.strip_suffix('\\r'), Some(\"PLANNING\" | \"REVISING_PLAN\" | \"AMENDING_PLAN\"))) {"),
 ("rs-nonready-line-boundary", RS, "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {",
    "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? || phase.as_str().is_some_and(|p| matches!(p.strip_suffix(['\\x0b', '\\u{85}', '\\u{2028}']), Some(\"PLANNING\" | \"REVISING_PLAN\" | \"AMENDING_PLAN\"))) {"),
 ("rs-nonready-homoglyph", RS, "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {",
    "    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? || phase.as_str().is_some_and(|p| matches!(p.replace('Р', \"P\").replace('Е', \"E\").replace('А', \"A\").as_str(), \"PLANNING\" | \"REVISING_PLAN\" | \"AMENDING_PLAN\")) {"),
 ("v1-noop-phase-separator", PP, V1_NOOP, V1_NOOP.replace("?.as_str() == Some(ONE_TARGET_PHASE)", "?.as_str().map(|p| p.replace(['-', ' '], \"_\")).as_deref() == Some(ONE_TARGET_PHASE)")),
 ("v1-noop-phase-cr", PP, V1_NOOP, V1_NOOP.replace("?.as_str() == Some(ONE_TARGET_PHASE)", "?.as_str().map(|p| p.strip_suffix('\\r').unwrap_or(p)) == Some(ONE_TARGET_PHASE)")),
]
