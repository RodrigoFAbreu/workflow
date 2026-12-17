use super::*;

#[test]
fn format_error_keeps_line_and_description() {
    let error = parse_backlog_bytes(b"# comment\n\xff").unwrap_err();
    assert_eq!(error.line, 2);
    assert_eq!(error.what, "the file is not valid UTF-8");
    assert_eq!(error.to_string(), "line 2: the file is not valid UTF-8");
}

#[test]
fn validation_keeps_all_violations_in_stable_source_order() {
    let text = "version: 0\nitems:\n  - id: xxx\n    release: \"!\"\n    depends_on: [xxx]";
    let error = parse_and_validate(BacklogInput::Text(text), Path::new("."), "b.yaml").unwrap_err();
    assert_eq!(
        error.attr("code"),
        Some(&Attr::Str("backlog_invalid".into()))
    );
    assert_eq!(error.attr("next_step"), Some(&Attr::Str(NEXT_CHECK.into())));
    let Some(Attr::Json(violations)) = error.attr("violations") else {
        panic!("no violations")
    };
    assert_eq!(
        violations
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v[0].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 3, 3, 3, 4, 4, 5, 5]
    );
    assert!(error
        .message()
        .starts_with("b.yaml:1: `version` must be 1\nb.yaml:3: the item has no `title`"));
}

#[test]
fn edit_keeps_comments_and_inserts_after_the_status_row() {
    let text = "items:\n  - id: xyz\n    status: 'next' # note\n    title: A\nversion: 1";
    let (data, lines) = parse_backlog(text).unwrap();
    let edited = set_status_text(text, &data, &lines, "xyz", "done", Some("v1")).unwrap();
    assert_eq!(edited, "items:\n  - id: xyz\n    status: done # note\n    release: \"v1\"\n    title: A\nversion: 1");
}

#[test]
fn bk1_conflict_reports_the_next_step() {
    let error = crate::pure_state::backlog_decl::conflict_error(&[(
        "plan_stage".into(),
        "docs/backlog.yaml".into(),
    )]);
    let message = "the declared backlog paths are protected by the work item's artifact declaration: `docs/backlog.yaml` (plan stage)";
    let next_step = "move the path out of the protected area in the `backlog` key (`docs/backlog.yaml` and `docs/ROADMAP.md` are never protected), then retry";
    assert_eq!(error.class(), "BacklogError");
    assert_eq!(error.message(), message);
    assert_eq!(error.attr("message"), Some(&Attr::Str(message.into())));
    assert_eq!(error.attr("next_step"), Some(&Attr::Str(next_step.into())));
    assert_eq!(error.attr("violations"), Some(&Attr::Json(json!([]))));
}
