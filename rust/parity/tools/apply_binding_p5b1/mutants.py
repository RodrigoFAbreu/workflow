"""(name, file, old, new) mutants of the slice P5b-1 Rust sources: one text substitution each; the old
text must occur exactly once in the file. Structural (a dropped check, a dropped or swapped attribute, a
swapped branch or order) and value-level (a member set narrowed or widened, hashing dropped, a trim or
case fold, `None` taken for a match, `""` for `None`, `repr` for `str`, a wrong exception class).
`group(name, file)` names the infixes of the case ids that exercise a mutant, against which it is run
first."""
D = "rust/crates/workflow-core/src/"
AB = D + "pure_state/apply_binding.rs"
OP = D + "pure_state_ops16.rs"
GROUPS = {"ap": ["p5b1-applyplan-"], "dir": [""], "sel": ["p5b1-select-", "p5b1-binding-"],
          "bd": ["p5b1-binding-"], "ct": ["p5b1-content-", "p5b1-binding-content-"], "op": ["p5b1-binding-"]}


def group(name, rel):
    return GROUPS[name.split("-", 1)[0]]


AP_VER = ('    if !in_frozenset(\n        get(work_item, "governing_workflow_version")?,\n'
          '        c::TWO_STAGE_PLAN_REVIEW_VERSIONS,\n    )? {')
AP_PUB = '        c::PLAN_REVIEW_DURABLE_FEEDBACK_CHECK_STATUSES,\n    )? {'
AP_FIELDS = '    let fields = parse_review_feedback_binding_fields(feedback_content);\n    let status = fields.status.as_deref();\n'
SEL_MAN = ('            repo_root,\n            &apply_review_bundle_dir(repo_root, work_item_id, stage)?,\n        ),\n'
           '        Path::new(MANIFEST_FILENAME),')
M = [
    # assert_apply_plan_review_feedback
    ("ap-ver-drop", AB, AP_VER, AP_VER.replace(")? {", ")? && false {")),
    ("ap-ver-no-hash", AB, AP_VER, AP_VER.replace("in_frozenset", "in_tuple").replace(")? {", ") {")),
    ("ap-ver-only-v22", AB, AP_VER, AP_VER.replace("c::TWO_STAGE_PLAN_REVIEW_VERSIONS", '&["2.2"]')),
    ("ap-ver-widened-v1", AB, AP_VER, AP_VER.replace("c::TWO_STAGE_PLAN_REVIEW_VERSIONS", '&["1", "2.1", "2.2"]')),
    ("ap-ver-trim", AB, AP_VER, AP_VER.replace('get(work_item, "governing_workflow_version")?,',
                                               '&Value::from(get(work_item, "governing_workflow_version")?.as_str()'
                                               '.map(str::trim).unwrap_or("x")),')),
    ("ap-status-block-only", AB, '    if status != Some("REVISE") {', '    if status == Some("BLOCK") {'),
    ("ap-status-route-swap", AB, '        let routes = if status == Some("BLOCK") {',
     '        let routes = if status != Some("APPROVE") {'),
    ("ap-status-repr-str", AB, "py_repr_value(&opt_value(fields.status.clone()))",
     "py_str_value(&opt_value(fields.status.clone()))"),
    ("ap-status-id-str", AB, "                py_repr_str(work_item_id),\n                py_repr_value(&opt_value(fields.status",
     "                work_item_id.to_owned(),\n                py_repr_value(&opt_value(fields.status"),
    ("ap-status-class", AB, '"FeedbackStatusNotApplicableError"', '"FeedbackNotForConsumedContentError"'),
    ("ap-pub-drop", AB, AP_PUB, AP_PUB.replace(")? {", ")? && false {")),
    ("ap-pub-one", AB, AP_PUB, AP_PUB.replace("c::PLAN_REVIEW_DURABLE_FEEDBACK_CHECK_STATUSES", '&["PUBLISHED_UNBOUND"]')),
    ("ap-pub-widened-bound", AB, AP_PUB, AP_PUB.replace("c::PLAN_REVIEW_DURABLE_FEEDBACK_CHECK_STATUSES",
                                                        '&["PUBLISHED_UNBOUND", "EDIT_IN_PROGRESS", "BOUND"]')),
    ("ap-pub-no-hash", AB, "    if !in_frozenset(\n        publication_status,\n" + AP_PUB,
     "    if !in_tuple(\n        publication_status,\n" + AP_PUB.replace(")? {", ") {")),
    ("ap-order-pub-before-status", AB, AP_FIELDS,
     "    if !in_frozenset(publication_status, c::PLAN_REVIEW_DURABLE_FEEDBACK_CHECK_STATUSES)? {\n"
     '        return Ok("bundle");\n    }\n' + AP_FIELDS),
    ("ap-consumed-null-drop", AB, "    if consumed.is_null() {\n        // `record", "    if consumed.is_null() && false {\n        // `record"),
    ("ap-record-status-repr", AB, 'py_str_value(py_subscript(&record, "status")?)', 'py_repr_value(py_subscript(&record, "status")?)'),
    ("ap-record-none-text", AB, '"None".to_owned()', '"null".to_owned()'),
    ("ap-no-consumed-class", AB, '"FeedbackNotForConsumedContentError",\n            format!(\n                "{} records no',
     '"FeedbackContentMismatchError",\n            format!(\n                "{} records no'),
    ("ap-legacy-ignored", AB, '    if py_truthy(py_subscript(consumed, "legacy")?) {', '    if false && py_truthy(py_subscript(consumed, "legacy")?) {'),
    ("ap-legacy-name-absent-ok", AB, "        if fields.work_item.as_deref() != Some(work_item_id) {",
     "        if fields.work_item.is_some() && fields.work_item.as_deref() != Some(work_item_id) {"),
    ("ap-legacy-name-casefold", AB, "        if fields.work_item.as_deref() != Some(work_item_id) {",
     "        if fields.work_item.as_deref().map(str::to_lowercase).as_deref() != Some(work_item_id.to_lowercase().as_str()) {"),
    ("ap-legacy-bundle", AB, '        return Ok("durable");\n    }\n    let feedback_content_id',
     '        return Ok("bundle");\n    }\n    let feedback_content_id'),
    ("ap-rcid-none-ok", AB, "    if !py_eq(&feedback_content_id, consumed_id) {",
     "    if !feedback_content_id.is_null() && !py_eq(&feedback_content_id, consumed_id) {"),
    ("ap-rcid-trim", AB, '    let consumed_id = py_subscript(consumed, "review_content_id")?;',
     '    let consumed_id = &Value::from(py_subscript(consumed, "review_content_id")?.as_str().unwrap_or("").trim_end().to_owned());'),
    ("ap-rcid-drop", AB, "    if !py_eq(&feedback_content_id, consumed_id) {", "    if false {"),
    # _apply_review_bundle_dir and the stage test
    ("dir-plan-unscoped", AB, 'return resolve_bundle_dir(repo_root, work_item_id, Some("plan"));',
     "return resolve_bundle_dir(repo_root, work_item_id, None);"),
    ("dir-always-plan", AB, "    resolve_bundle_dir(repo_root, work_item_id, None)\n}",
     '    resolve_bundle_dir(repo_root, work_item_id, Some("plan"))\n}'),
    ("dir-stage-trim", AB, '    stage.as_str() == Some("plan")', '    stage.as_str().map(str::trim) == Some("plan")'),
    ("dir-stage-casefold", AB, '    stage.as_str() == Some("plan")', '    stage.as_str().map(str::to_lowercase).as_deref() == Some("plan")'),
    ("dir-stage-truthy", AB, '    stage.as_str() == Some("plan")', '    stage.as_str() == Some("plan") || stage == &Value::Bool(true)'),
    ("dir-stage-prefix", AB, '    stage.as_str() == Some("plan")', '    stage.as_str().is_some_and(|s| s.starts_with("pla"))'),
    # apply_review_feedback_binding_selection
    ("sel-ver-drop", AB, "        if !in_frozenset(gv, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {", "        if false {"),
    ("sel-ver-only-v22", AB, "        if !in_frozenset(gv, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {", '        if gv.as_str() != Some("2.2") {'),
    ("sel-legacy-drop", AB, '        if consumed.is_null() || py_truthy(py_subscript(consumed, "legacy")?) {', "        if consumed.is_null() {"),
    ("sel-consumed-null-drop", AB, '        if consumed.is_null() || py_truthy(py_subscript(consumed, "legacy")?) {',
     '        if py_truthy(py_subscript(consumed, "legacy")?) {'),
    ("sel-impl-v21", AB, '    } else if gv.as_str() != Some("2.2")', "    } else if !in_frozenset(gv, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)?"),
    ("sel-impl-ver-drop", AB, '    } else if gv.as_str() != Some("2.2")', "    } else if false"),
    ("sel-impl-phase-drop", AB, '        || get(work_item, "phase")?.as_str() != Some("APPLYING_REVIEW_FEEDBACK")', "        || false"),
    ("sel-impl-phase-trim", AB, '        || get(work_item, "phase")?.as_str() != Some("APPLYING_REVIEW_FEEDBACK")',
     '        || get(work_item, "phase")?.as_str().map(str::trim) != Some("APPLYING_REVIEW_FEEDBACK")'),
    ("sel-status-drop", AB, '    if header_field(&fields, "status").as_deref() != Some("REVISE")\n', "    if false\n"),
    ("sel-rcid-drop", AB, '        || header_field(&fields, "review_content_id").is_none()', "        || false"),
    ("sel-manifest-drop", AB, "    if read_manifest_binding_fields(&manifest_path)?.0.is_none() {", "    if false {"),
    ("sel-manifest-base", AB, "    if read_manifest_binding_fields(&manifest_path)?.0.is_none() {",
     "    if read_manifest_binding_fields(&manifest_path)?.1.is_none() {"),
    ("sel-manifest-error-bundle", AB, "    if read_manifest_binding_fields(&manifest_path)?.0.is_none() {",
     "    if read_manifest_binding_fields(&manifest_path).map_or(true, |f| f.0.is_none()) {"),
    ("sel-manifest-root-ignored", AB, SEL_MAN, SEL_MAN.replace("            repo_root,\n", '            Path::new("."),\n', 1)),
    # assert_apply_review_feedback_binding
    ("bd-stage-check-drop", AB, "    if !in_tuple(stage, c::APPLY_REVIEW_BINDING_STAGES) {", "    if false {"),
    ("bd-stage-check-trim", AB, "    if !in_tuple(stage, c::APPLY_REVIEW_BINDING_STAGES) {",
     '    if !in_tuple(&Value::from(stage.as_str().map(str::trim).unwrap_or("?")), c::APPLY_REVIEW_BINDING_STAGES) {'),
    ("bd-stage-repr-str", AB, "                py_repr_value(stage)\n", "                py_str_value(stage)\n"),
    ("bd-stage-class", AB, '            "ValueError",', '            "TypeError",'),
    ("bd-attr-binding-drop", AB, '        exc.set_attr("binding", Attr::Str(binding.to_owned()));\n', ""),
    ("bd-attr-bundle-drop", AB, '        exc.set_attr("bundle_id", Attr::OptStr(bundle_id));\n', ""),
    ("bd-attr-binding-fixed", AB, "Attr::Str(binding.to_owned())", 'Attr::Str("bundle".to_owned())'),
    ("bd-attr-bundle-none", AB, "Attr::OptStr(bundle_id)", "Attr::OptStr(None)"),
    ("bd-attr-bundle-empty-for-none", AB, "Attr::OptStr(bundle_id)", "Attr::OptStr(Some(bundle_id.unwrap_or_default()))"),
    ("bd-attr-on-selection-errors", AB, "    )?;\n    let mut bundle_id: Option<String> = None;",
     '    ).map_err(|mut e| {\n        e.set_attr("binding", Attr::Str("bundle".into()));\n        e\n    })?;\n'
     "    let mut bundle_id: Option<String> = None;"),
    ("bd-bundle-id-not-kept", AB, "    *bundle_id = Some(computed.clone());\n", ""),
    ("bd-base-default-none", AB, '        py_subscript(work_item, "base_commit")?,\n        work_item_id,',
     '        get(work_item, "base_commit")?,\n        work_item_id,'),
    ("bd-match-skipped", AB, "        work_item_id,\n    )?;\n    let mut out", "        work_item_id,\n    )\n    .ok();\n    let mut out"),
    ("bd-result-rcid-null", AB, "        opt_value(parse_feedback_review_content_id(feedback_content)),", "        Value::Null,"),
    ("bd-result-binding", AB, 'out.insert("binding".into(), Value::from("bundle"));', 'out.insert("binding".into(), Value::from("content"));'),
    ("bd-dispatch-swap", AB, '    let attempt = if binding == "content" {', '    let attempt = if binding != "content" {'),
    # _content_bound_apply_review_feedback
    ("ct-named-drop", AB, "        if named != work_item_id {", "        if false {"),
    ("ct-named-absent-refused", AB, '    if let Some(named) = header_field(&fields, "work_item") {',
     '    if let Some(named) = header_field(&fields, "work_item").or(Some(String::new())) {'),
    ("ct-named-class", AB, '"FeedbackBundleMismatchError",', '"FeedbackContentMismatchError",'),
    ("ct-consumed-drop", AB, "        if !py_eq(&feedback_content_id, &consumed_id) {", "        if false {"),
    ("ct-consumed-none-ok", AB, "        if !py_eq(&feedback_content_id, &consumed_id) {",
     "        if !feedback_content_id.is_null() && !py_eq(&feedback_content_id, &consumed_id) {"),
    ("ct-consumed-class", AB, '"FeedbackContentMismatchError",\n                format!(\n                    "{}: the feedback\'s review_content_id {} is not the consumed',
     '"ReviewBundleManifestMismatchError",\n                format!(\n                    "{}: the feedback\'s review_content_id {} is not the consumed'),
    ("ct-plan-record-unvalidated", AB, '        let record = plan_review_binding_record(work_item, work_item_id)?;\n        consumed_id =',
     '        let record = get(work_item, "plan_review_binding")?.clone();\n        consumed_id ='),
    ("ct-cmp-bundle-drop", AB, '            "bundle_id",\n            recorded("bundle_id"),', '            "bundle_id",\n            Value::String(bundle_id.clone()),'),
    ("ct-cmp-wid-drop", AB, '            recorded("work_item_id"),', "            Value::from(work_item_id),"),
    ("ct-cmp-stage-drop", AB, '            recorded("stage"),', "            stage.clone(),"),
    ("ct-cmp-base-drop", AB, "            Value::String(base),", '            py_subscript(work_item, "base_commit")?.clone(),'),
    ("ct-cmp-base-always", AB, "    if let Some(base) = manifest_base_commit {", "    if let Some(base) = manifest_base_commit.or(Some(String::new())) {"),
    ("ct-cmp-rcid-drop", AB, '            recorded("review_content_id"),\n            consumed_id,', "            consumed_id.clone(),\n            consumed_id,"),
    ("ct-cmp-rcid-every-stage", AB, "    if is_plan(stage) {\n        comparisons.push((", "    if true {\n        comparisons.push(("),
    ("ct-cmp-order-reversed", AB, "    for (field, recorded, expected, what) in comparisons {",
     "    for (field, recorded, expected, what) in comparisons.into_iter().rev() {"),
    ("ct-cmp-note-moved", AB, '            let note = if field == "work_item_id" {', '            let note = if field == "stage" {'),
    ("ct-cmp-repr-str", AB, "                    py_repr_value(&recorded),", "                    py_str_value(&recorded),"),
    ("ct-cmp-what-stage", AB, 'format!("the {stage_text} stage")', 'format!("the {stage_text}")'),
    ("ct-stage-text-repr", AB, "    let stage_text = py_str_value(stage);", "    let stage_text = py_repr_value(stage);"),
    ("ct-cmp-class", AB, '"ReviewBundleManifestMismatchError",\n                format!(', '"FeedbackContentMismatchError",\n                format!('),
    ("ct-final-drop", AB, "    if !py_eq(&feedback_content_id, &manifest_content_id) {", "    if false {"),
    ("ct-final-none-ok", AB, "    if !py_eq(&feedback_content_id, &manifest_content_id) {",
     "    if !feedback_content_id.is_null() && !py_eq(&feedback_content_id, &manifest_content_id) {"),
    ("ct-final-class", AB, '"FeedbackContentMismatchError",\n            format!(\n                "{}: the feedback\'s review_content_id {} is not the reviewed',
     '"ReviewBundleManifestMismatchError",\n            format!(\n                "{}: the feedback\'s review_content_id {} is not the reviewed'),
    ("ct-compute-errors-ignored", AB, "    let (bundle_id, _) = compute_bundle_id(&bundle_dir, None)?;",
     "    let bundle_id = compute_bundle_id(&bundle_dir, None).map(|r| r.0).unwrap_or_default();"),
    ("ct-root-ignored", AB, "    let bundle_dir = py_join(repo_root, &bundle_rel);", '    let bundle_dir = py_join(Path::new("."), &bundle_rel);'),
    ("ct-adv-bid-drop", AB, "        if reviewed != bundle_id {", "        if false {"),
    ("ct-adv-base-drop", AB, "        if !py_eq(&reviewed, base) {", "        if false {"),
    ("ct-adv-base-no-keyerror", AB, '        let base = py_subscript(work_item, "base_commit")?;\n        let reviewed',
     '        let base = get(work_item, "base_commit")?;\n        let reviewed'),
    ("ct-adv-join", AB, 'advisories.join("; ")', 'advisories.join(", ")'),
    ("ct-adv-empty-string", AB, "        if advisories.is_empty() {\n            Value::Null", '        if advisories.is_empty() {\n            Value::from("")'),
    ("ct-adv-order", AB, '    let mut out = Map::new();\n    out.insert("binding".into(), Value::from("content"));',
     '    advisories.reverse();\n    let mut out = Map::new();\n    out.insert("binding".into(), Value::from("content"));'),
    ("ct-result-bundle-null", AB, '    out.insert("bundle_id".into(), Value::String(bundle_id));', '    out.insert("bundle_id".into(), Value::Null);'),
    ("ct-result-rcid-null", AB, '    out.insert("review_content_id".into(), feedback_content_id);', '    out.insert("review_content_id".into(), Value::Null);'),
    # the shim's attribute view
    ("op-attr-unset-null", OP, '        None => Value::from("@unset"),', "        None => Value::Null,"),
]

# The cross-review's eight mutants (each was killed only by the cases of gen_cases.py's "situations no rule
# above produced" block): the compatibility rule at each of the three bundle-directory call sites, a
# comparison of `str()` forms, `None == None` refused, the work item and stage comparisons swapped, and
# the named work item compared with the id trimmed.
CMP = "        if !py_eq(&recorded, &expected) {"
BD_DIR = ("    let bundle_dir = py_join(\n        repo_root,\n        &apply_review_bundle_dir(repo_root, work_item_id, stage)?,\n"
          "    );\n    let (computed, _)")
CT_DIR = "    let bundle_rel = apply_review_bundle_dir(repo_root, work_item_id, stage)?;"
SCOPED_CALL = "&apply_review_bundle_dir(repo_root, work_item_id, stage)?"
COMPAT_CALL = "&resolve_bundle_dir(repo_root, work_item_id, None)?"
WID_T = ('        (\n            "work_item_id",\n            recorded("work_item_id"),\n            Value::from(work_item_id),\n'
         '            "this work item".to_owned(),\n        ),\n')
STAGE_T = ('        (\n            "stage",\n            recorded("stage"),\n            stage.clone(),\n'
           '            format!("the {stage_text} stage"),\n        ),\n')
M += [
    ("sel-dir-compat", AB, SEL_MAN, SEL_MAN.replace(SCOPED_CALL, COMPAT_CALL)),
    ("bd-dir-compat", AB, BD_DIR, BD_DIR.replace(SCOPED_CALL, COMPAT_CALL)),
    ("ct-dir-compat", AB, CT_DIR, "    let bundle_rel = resolve_bundle_dir(repo_root, work_item_id, None)?;"),
    ("ct-cmp-str-coerce", AB, CMP, "        if py_str_value(&recorded) != py_str_value(&expected) {"),
    ("ct-adv-base-str-coerce", AB, "        if !py_eq(&reviewed, base) {",
     "        if py_str_value(&reviewed) != py_str_value(base) {"),
    ("ct-cmp-null-both-refused", AB, CMP, "        if recorded.is_null() || !py_eq(&recorded, &expected) {"),
    ("ct-cmp-order-wid-stage", AB, WID_T + STAGE_T, STAGE_T + WID_T),
    ("ct-named-trim-id", AB, "        if named != work_item_id {", "        if named != work_item_id.trim_end() {"),
]
