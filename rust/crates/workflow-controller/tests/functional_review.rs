//! Tests of `functional_review` under the class and test names of `tests/test_functional_review.py`,
//! for what is ported. The `c16-*` parity cases compare every value, refusal and text with Python.

mod scratch_repo;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use scratch_repo::{git, Folder};
use serde_json::{json, Value as Json};
use workflow_controller::functional_review::{
    self as fr, Entry, Flow, Refusal, RefusalKind, ReviewError,
};
use workflow_controller::protocol_schema::Schema;
use workflow_controller::value::{loads, Value};
use workflow_platform::process::Interrupts;

const TABLE_HEAD: &str = "| id | do | expect |\n| --- | --- | --- |\n";

fn value(json: &Json) -> Value {
    loads(&json.to_string()).unwrap()
}

fn checklist(body: &str) -> String {
    format!(
        "# Active\n\n## Functional review checklist\n\n{body}\n\n## Next section\n\nnot a flow\n"
    )
}

fn flows(text: &str) -> Vec<Flow> {
    fr::read_flows(text, None).unwrap()
}

/// The flows of a section with this body.
fn read(body: &str) -> Vec<Flow> {
    flows(&checklist(body))
}

fn labels(body: &str) -> Vec<String> {
    read(body).into_iter().map(|flow| flow.label).collect()
}

fn refused<T: std::fmt::Debug>(answer: fr::Result<T>, kind: RefusalKind) -> Refusal {
    match answer {
        Err(ReviewError::Refused(refusal)) if refusal.kind == kind => refusal,
        other => panic!("expected {kind:?}, not {other:?}"),
    }
}

fn refusal_of(text: &str) -> Refusal {
    refused(
        fr::read_flows(text, None),
        RefusalKind::ChecklistUnrecognised,
    )
}

fn refusal(body: &str) -> Refusal {
    refusal_of(&checklist(body))
}

fn fact(refusal: &Refusal, name: &str) -> Value {
    refusal.fact(name).cloned().unwrap_or(Value::None)
}

fn reason(refusal: &Refusal) -> String {
    match refusal.fact("reason") {
        Some(Value::Str(reason)) => reason.clone(),
        other => panic!("no reason: {other:?}"),
    }
}

fn check(refusal: &Refusal, shape: &str, recognised: usize, names: &[&str]) {
    let total = recognised + names.len();
    for (name, expected) in [
        ("shape", json!(shape)),
        ("recognised", json!(recognised)),
        ("total", json!(total)),
        ("unrecognised", json!(names)),
        ("section", json!(fr::SECTION_TITLE)),
    ] {
        assert_eq!(fact(refusal, name), value(&expected), "{name}");
    }
}

mod section_test {
    use super::*;

    #[test]
    fn test_the_section_ends_at_a_heading_of_the_same_or_higher_level() {
        let text = "# A\n## Functional review checklist\nx\n### Sub\ny\n## Other\nz\n";
        let section = fr::checklist_section(text).unwrap();
        assert_eq!(section.level, 2);
        assert_eq!(section.lines, ["x", "### Sub", "y"]);
        let deeper = "### Functional review checklist\nx\n## Higher\n";
        assert_eq!(fr::checklist_section(deeper).unwrap().lines, ["x"]);
    }

    #[test]
    fn test_no_section_is_none_and_the_title_is_case_insensitive() {
        assert!(fr::checklist_section("## Something else\n| A | b |\n").is_none());
        assert!(fr::checklist_section("## FUNCTIONAL REVIEW CHECKLIST\nx\n").is_some());
    }

    #[test]
    fn test_a_heading_inside_a_fence_neither_starts_nor_ends_the_section() {
        let text = "## Functional review checklist\n```bash\n# comment\n## Other\n```\n**A. one.** go\n## End\n";
        let section = fr::checklist_section(text).unwrap();
        assert!(section.lines.iter().any(|line| line == "**A. one.** go"));
        assert_eq!(flows(text)[0].label, "A");
        let title = "```\n## Functional review checklist\n**A. x.**\n```\n";
        assert!(fr::checklist_section(title).is_none());
    }
}

mod flow_shapes_test {
    use super::*;

    #[test]
    fn test_table_rows_below_a_header_and_separator() {
        let rows = "| # | do | expect |\n| --- | --- | --- |\n| A | one | ok |\n| 2 | two | ok |\n";
        let flows = read(&format!("{rows}\nafter"));
        let named: Vec<_> = flows.iter().map(|f| (&*f.flow_id, &*f.label)).collect();
        assert_eq!(named, [("flow-1", "A"), ("flow-2", "2")]);
        assert_eq!(flows[0].text, "| A | one | ok |");
        let refusal = refusal(&format!("{rows}| long | no | label |\n\nafter"));
        check(&refusal, "table", 2, &["long"]);
    }

    #[test]
    fn test_bold_labelled_paragraphs_with_each_punctuation() {
        let body =
            "**Setup.** not a flow\n\n**A. First.** run it\nsecond line\n\n**B) Second.** go\n\n\
                    **3: Third.** go\n\n**Flows.** nope\n\n**Test data.** nope";
        assert_eq!(labels(body), ["A", "B", "3"]);
        assert_eq!(read(body)[0].text, "**A. First.** run it\nsecond line");
    }

    #[test]
    fn test_headings_below_the_sections_own() {
        let body = "### Setup\nnot\n\n### Flows\nnot\n\n### A. First\ndo a\n\n#### detail\nmore\n\n\
                    ### Flow 2\ndo b\n\n### Test data\nno\n\n### Known limitations\nno\n\n### Notes\nno";
        assert_eq!(labels(body), ["A", "2"]);
        let first = &read(body)[0].text;
        assert!(first.contains("#### detail") && !first.contains("do b"));
    }

    #[test]
    fn test_a_top_level_numbered_list() {
        let body = "1. first\n   continued\n2. second\n\n   still second\n3) third\n\nA closing paragraph.";
        assert_eq!(labels(body), ["1", "2", "3"]);
        assert_eq!(read(body)[1].text, "2. second\n\n   still second");
        assert_eq!(read(body)[0].text, "1. first\n   continued");
    }

    #[test]
    fn test_the_first_rule_that_finds_a_flow_decides() {
        assert_eq!(
            labels("**A. bold.** x\n\n1. numbered\n\n**B. more.** y\n"),
            ["A", "B"]
        );
        let held =
            "### Setup\n\n1. numbered\n\n**A. bold.** x\n\n| # | d |\n| --- | --- |\n| B | y |\n";
        assert_eq!(labels(held), ["B"]);
        assert_eq!(
            labels("### Setup\n\n1. numbered\n\n**A. bold.** x\n"),
            ["A"]
        );
    }

    #[test]
    fn test_fenced_lines_are_never_a_flow_for_any_rule() {
        let fenced =
            "```\n# heading\n| A | x |\n| --- | --- |\n| B | y |\n**C. bold.** x\n1. item\n```\n";
        for (body, label) in [
            (
                format!("| # | d |\n| --- | --- |\n| Q | q |\n{fenced}"),
                "Q",
            ),
            (format!("{fenced}**D. real.** go\n"), "D"),
            (format!("### A. real\n{fenced}"), "A"),
            (format!("1. real\n{fenced}"), "1"),
        ] {
            assert_eq!(labels(&body), [label]);
        }
        assert_eq!(labels("~~~\n**A. no.**\n~~~\n**B. yes.** go\n"), ["B"]);
    }

    #[test]
    fn test_a_bold_paragraph_with_a_blank_line_inside_a_fence_stays_whole() {
        let flows = read("**A. One.** run:\n```\nx\n\ny\n```\nthen\n\n**B. Two.** go\n");
        assert!(flows[0].text.contains("y\n```\nthen"));
    }

    #[test]
    fn test_a_bold_expected_paragraph_after_a_blank_line_stays_in_its_flow() {
        let expected = "**Expected:** output must be workflow-controller 1.18.0 and exit 0.";
        let body = format!(
            "**A. Local version.** Run the version command.\n\n{expected}\n\n**B. Other.** go\n\n\
             **Known limitations**\nnone\n"
        );
        assert_eq!(labels(&body), ["A", "B"]);
        let flows = read(&body);
        assert!(flows[0].text.contains(expected));
        assert!(
            !flows[1].text.contains("Expected") && !flows[1].text.contains("Known limitations")
        );
        let sandbox = fr::PromptFacts {
            clone_dir: "/c".as_ref(),
            output_dir: "/o".as_ref(),
            head: "h",
            checklist_blob: "b",
            writable: &[],
            refused: &[],
            timeout_seconds: 60,
            limits: &fr::SANDBOX_LIMITS,
        };
        assert!(fr::tester_prompt(&flows, &sandbox).contains(expected));
    }

    #[test]
    fn test_any_bold_label_after_a_blank_line_stays_in_its_flow_until_a_section() {
        for label in [
            "Expectation:",
            "Check:",
            "Verify:",
            "Success:",
            "Then:",
            "Expected result:",
        ] {
            let flows = read(&format!(
                "**A. Local version.** Run it.\n\n**{label}** exit 0.\n\n**B. Other.** go\n"
            ));
            assert!(flows[0].text.contains(&format!("**{label}** exit 0.")));
            assert!(!flows[1].text.contains("exit 0"));
        }
        for section in ["Known limitations", "Setup", "Test data", "Out of scope"] {
            let flows = read(&format!("**A. One.** go\n\n**{section}**\nnote\n"));
            assert!(!flows[0].text.contains(section));
        }
    }

    #[test]
    fn test_a_word_is_ignored_and_a_digit_token_that_is_no_label_is_refused() {
        assert_eq!(labels("**AB. no.** x\n\n**12. yes.** x\n"), ["12"]);
        let refusal = refusal("**AB. no.** x\n\n**123. no.** x\n\n**12. yes.** x\n");
        assert_eq!(fact(&refusal, "unrecognised"), value(&json!(["123"])));
    }

    #[test]
    fn test_a_checklist_with_no_flow_is_unrecognised() {
        for body in [
            "Just prose.",
            "### Setup\nnothing",
            "",
            "- bullets only",
            "**Setup.** only",
        ] {
            let refusal = refusal(body);
            assert_eq!(refusal.kind.code(), "checklist_unrecognised");
            let needles = [fr::SECTION_TITLE, "functional.automated"];
            for needle in needles.iter().chain(&fr::FLOW_SHAPES) {
                assert!(refusal.message.contains(needle), "{needle}");
            }
        }
        let missing = refusal_of("# Active\n\n## Goal\n\n**A. x.** y\n");
        assert!(missing.message.contains("missing"));
    }
}

/// Without the test that reads two committed checklists of the Controller, which are not here.
mod label_grammar_test {
    use super::*;

    #[test]
    fn test_every_accepted_label_form_in_each_shape() {
        for label in [
            "A", "7", "F1", "H10", "3a", "6.1", "6.1b", "6b-split", "F1-retry",
        ] {
            for body in [
                format!("{TABLE_HEAD}| {label} | do | ok |\n| Z9 | do | ok |\n"),
                format!("**{label}. One.** go\n\n**Z9. Two.** go\n"),
                format!("### {label}. One\ngo\n\n### Z9. Two\ngo\n"),
            ] {
                assert_eq!(labels(&body), [label, "Z9"]);
            }
        }
        for label in ["1", "12", "123", "3a", "6.1", "6b-split", "6.1b"] {
            assert_eq!(
                labels(&format!("{label}. one\n{label}) two\n")),
                [label, label]
            );
        }
    }

    #[test]
    fn test_flow_headings_take_the_same_label() {
        let body = "### Flow 6.1\ndo a\n\n### Flow 6.2\ndo b\n\n### Flow 3\nc\n\n### Flow\nd\n";
        assert_eq!(labels(body), ["6.1", "6.2", "3", "Flow"]);
    }

    #[test]
    fn test_flow_headings_that_are_not_a_whole_label_keep_the_old_label() {
        let body = "### Flow F1-retry-again\na\n\n### Flow 6.1.123\nb\n\n### Flow 6.1. Title\nc\n";
        assert_eq!(labels(body), ["F1-retry-again", "6", "6.1"]);
    }

    #[test]
    fn test_a_table_of_no_labels_names_its_first_cells() {
        let body = format!("{TABLE_HEAD}| 6 `step` | do | ok |\n| 1 (optional) | do | ok |\n");
        let refusal = refusal(&body);
        assert_eq!(
            fact(&refusal, "first_cells"),
            value(&json!(["6 `step`", "1 (optional)"]))
        );
        assert!(reason(&refusal).contains("6 `step`"));
        assert!(refusal.fact("recognised").is_none());
    }
}

mod flow_ends_test {
    use super::*;

    fn interior(body: &str) -> (Refusal, Vec<Value>) {
        let refusal = refusal(body);
        let Some(Value::List(lines)) = refusal.fact("interior") else {
            panic!("no interior: {refusal:?}");
        };
        let lines = lines.clone();
        (refusal, lines)
    }

    #[test]
    fn test_a_section_line_between_two_flows_is_refused() {
        for line in [
            "**Setup** for this flow: make a directory.",
            "**Setup: none needed.**",
            "**Known limitations**",
            "**Out of scope.** later",
            "**Test data.**",
        ] {
            let (refusal, lines) = interior(&format!("**A. One.** go\n\n{line}\n\n**B. Two.** go"));
            assert_eq!(fact(&refusal, "shape"), value(&json!("bold")));
            assert_eq!(fact(&refusal, "recognised"), value(&json!(2)));
            assert_eq!(
                lines,
                [value(&json!({"line": 7, "before": "A", "after": "B"}))]
            );
            let reason = reason(&refusal);
            let start: String = line.chars().take(30).collect();
            assert!(reason.contains("line 7 ") && reason.contains(&start));
            assert!(refusal.message.contains("only partly recognised"));
        }
    }

    #[test]
    fn test_the_reported_line_is_the_line_of_the_file_that_holds_the_section() {
        let setup = "**Setup: run A again with --force before B.**";
        let body = format!("**A. One.** go\n\n{setup}\n\n**B. Two.** go");
        let text =
            format!("# Active\n\nintro\n\nmore\n\n## Functional review checklist\n\n{body}\n");
        let refusal = refusal_of(&text);
        let line = |refusal: &Refusal| match refusal.fact("interior") {
            Some(Value::List(lines)) => lines[0].get("line").cloned(),
            other => panic!("no interior: {other:?}"),
        };
        let at = text.split('\n').position(|line| line == setup).unwrap() + 1;
        assert_eq!(line(&refusal), Some(value(&json!(at))));
        let linked = |_: &str| Ok(Some(format!("\n{body}")));
        let answer = fr::read_flows(&checklist("[c](c.md)"), Some(&linked));
        let refusal = refused(answer, RefusalKind::ChecklistUnrecognised);
        assert_eq!(line(&refusal), Some(value(&json!(4))));
    }

    #[test]
    fn test_a_fenced_block_after_a_lone_heading_between_two_flows_is_refused() {
        let body = "**A. One.** go\n\n### Notes\n\n```\nsetup\n```\n\n**B. Two.** go";
        assert_eq!(interior(body).1[0].get("before"), Some(&value(&json!("A"))));
    }

    #[test]
    fn test_a_flows_line_with_words_inside_the_bold_stays_unread_between_two_flows() {
        let body =
            "**A. One.** go\n\n**Flows: run A again with --force before B.**\n\n**B. Two.** go";
        assert_eq!(labels(body), ["A", "B"]);
        assert!(read(body).iter().all(|flow| !flow.text.contains("--force")));
    }

    #[test]
    fn test_a_case_folding_character_in_a_label_or_qualifier_does_not_end_a_flow() {
        for header in [
            "**Optional \u{212a}. Extra.** run regression",
            "**Optional, \u{212a}. Extra.** run regression",
            "**\u{212a}. Extra.** run regression",
            "**Optional \u{17f}. Extra.** run regression",
            "**\u{212a}nown limitations**",
            "**\u{17f}etup**",
        ] {
            for tail in ["\n\n**B. Two.** go", ""] {
                let flows = read(&format!("**A. One.** go\n\n{header}\nverify exit 0{tail}"));
                assert!(flows[0].text.contains("verify exit 0"), "{header}");
                assert_eq!(flows[0].label, "A");
            }
        }
    }

    #[test]
    fn test_the_same_lines_before_the_first_and_after_the_last_flow_are_read() {
        let body =
            "**Setup** for this flow: make a directory.\n\n**A. One.** go\n\n**B. Two.** go\n\n\
                    **Setup: none needed.**\n\n**Known limitations**\nnotes\n";
        assert_eq!(labels(body), ["A", "B"]);
    }

    #[test]
    fn test_text_under_a_heading_or_a_flows_line_between_two_flows_is_refused() {
        for body in [
            "### Setup\nmake it",
            "### Notes for A\nsee A",
            "**Flows:** run it again with x",
            "### Notes\n\n**Flows:** run it again with x",
            "### Notes\n\nsee A",
        ] {
            let (_, lines) = interior(&format!("**A. One.** go\n\n{body}\n\n**B. Two.** go"));
            assert_eq!(lines[0].get("before"), Some(&value(&json!("A"))));
            assert_eq!(lines[0].get("after"), Some(&value(&json!("B"))));
        }
    }

    #[test]
    fn test_a_lone_heading_or_a_lone_flows_line_between_two_flows_is_read() {
        for body in [
            "### Notes",
            "**Flows:**",
            "**Flows and expected results**",
            "### Notes\n\n**Flows:**",
        ] {
            let body = format!("**A. One.** go\n\n{body}\n\n**B. Two.** go");
            assert_eq!(labels(&body), ["A", "B"]);
        }
    }

    #[test]
    fn test_the_evidence_holds_twenty_lines_at_most() {
        let lines: String = (0..30).map(|n| format!("line {n}\n")).collect();
        let (refusal, lines) = interior(&format!(
            "**A. One.** go\n\n### Notes\n{lines}\n**B. Two.** go"
        ));
        assert_eq!(lines.len(), 20);
        let reason = reason(&refusal);
        assert!(reason.contains("30 line(s)") && reason.contains("'line 0'"));
    }

    #[test]
    fn test_the_named_line_is_cut_at_sixty_characters() {
        let (refusal, _) = interior(&format!(
            "**A. One.** go\n\n### Notes\n{}\n\n**B. Two.** go",
            "x".repeat(90)
        ));
        let reason = reason(&refusal);
        assert!(reason.contains(&format!("'{}'", "x".repeat(60))));
        assert!(!reason.contains(&"x".repeat(61)));
    }

    #[test]
    fn test_a_qualified_header_starts_a_flow_and_ends_the_one_before() {
        for (header, label) in [
            ("**Then, 2. Run it again.** go", "2"),
            ("**Optional K. Title.** go", "K"),
            ("**Optional K.** Title", "K"),
            ("**Optional, K.** Title", "K"),
            ("**Optional K: Title.** go", "K"),
            ("**Optional extra, K. Title.** go", "K"),
            ("**optional K. Title.** go", "K"),
            ("**Required K) Title.** go", "K"),
            ("**CONDITIONAL K. Title.** go", "K"),
        ] {
            let body = format!("**A. One.** go\n\n{header}\n\n**B. Two.** go");
            assert_eq!(labels(&body), ["A", label, "B"], "{header}");
            let flows = read(&body);
            assert!(!flows[0].text.contains(&header[..12]));
            assert!(flows[1].text.starts_with(header) && !flows[1].text.contains("**B."));
        }
    }

    #[test]
    fn test_a_qualified_header_directly_after_a_flow_line_ends_it_too() {
        let body = "**A. One.** go\n**Optional K. Title.** go\n**B. Two.** go";
        assert_eq!(labels(body), ["A", "K", "B"]);
    }

    #[test]
    fn test_a_header_with_more_words_stays_in_its_flow() {
        for line in [
            "**Optional extra K. Title.**",
            "**If it fails, a. Retry it.**",
            "**Check step 2. It prints the version.**",
            "**Verify exit code 0. Output is empty.**",
            "**Optional.** later",
        ] {
            let body = format!("**A. One.** go\n\n{line} more\n\n**B. Two.** go");
            assert_eq!(labels(&body), ["A", "B"]);
            assert!(read(&body)[0].text.contains(line));
        }
    }

    #[test]
    fn test_a_header_spelled_with_a_space_after_the_stars_stays_in_its_flow() {
        for line in [
            "** K. Title.** x",
            "** Then, K. Title.** x",
            "** Optional K. Title.** x",
        ] {
            for after in ["", "\n\n**B. Two.** go"] {
                let flows = read(&format!("**A. One.** go\n\n{line}{after}"));
                assert!(flows[0].text.contains(line));
            }
        }
    }

    #[test]
    fn test_a_qualified_header_with_a_bad_label_is_partly_recognised() {
        let refusal = refusal("**A. One.** go\n\n**Optional, 123. Title.** x\n\n**B. Two.** go");
        check(&refusal, "bold", 2, &["123"]);
        assert!(refusal.fact("interior").is_none());
    }

    #[test]
    fn test_a_qualified_bold_line_beside_another_shape_is_refused() {
        for body in [
            "### A. One\nrun\n\n**Then, 2. Run it again.**\n\n### B. Two\nrun".to_owned(),
            "1. a\n2. b\n\n**Optional, K. Extra.** y".to_owned(),
            format!("{TABLE_HEAD}| A | do | ok |\n| B | do | ok |\n\n**Optional, K. Extra.** y"),
        ] {
            assert!(refusal(&body).fact("dropped").is_some(), "{body}");
        }
    }

    #[test]
    fn test_a_plain_bold_line_in_a_heading_flow_stays_flow_text() {
        let body = "### A. One\nrun\n\n**Expected.** ok\n\n### B. Two\nrun";
        assert_eq!(labels(body), ["A", "B"]);
    }
}

mod completeness_test {
    use super::*;

    #[test]
    fn test_a_table_of_nine_rows_with_three_labels() {
        let bad = ["3.x", "F1 b2", "Flow 4", "x 1", "y 1", "z 1"];
        let rows = ["A", "B", "C"].iter().chain(&bad);
        let rows: String = rows
            .map(|label| format!("| {label} | do | ok |\n"))
            .collect();
        let refusal = refusal(&format!("{TABLE_HEAD}{rows}"));
        check(&refusal, "table", 3, &bad);
        assert!(reason(&refusal).contains("recognised 3 of 9 items"));
    }

    #[test]
    fn test_the_refusal_names_eight_and_counts_the_rest() {
        let rows: String = (0..12).map(|n| format!("| w{n} x | d | o |\n")).collect();
        let refusal = refusal(&format!("{TABLE_HEAD}| A | do | ok |\n{rows}"));
        let Some(Value::List(names)) = refusal.fact("unrecognised") else {
            panic!("no names");
        };
        assert_eq!(names.len(), 12);
        let reason = reason(&refusal);
        assert!(reason.contains("and 4 more") && reason.contains("`w7 x`"));
        assert!(!reason.contains("`w8 x`"));
    }

    #[test]
    fn test_one_bad_item_in_each_other_shape() {
        for (body, shape, name) in [
            ("**A. One.** go\n\n**123. Two.** go\n", "bold", "123"),
            ("### A. One\ngo\n\n### F1b2. Two\ngo\n", "heading", "F1b2"),
            ("1. one\n\n1234. two\n", "numbered", "1234"),
        ] {
            check(&refusal(body), shape, 1, &[name]);
        }
    }

    #[test]
    fn test_the_message_says_partly_and_the_lead_for_none_stays() {
        let partly = refusal("**A. One.** go\n\n**123. Two.** go\n");
        assert!(partly.message.contains("only partly recognised"));
        assert!(!partly.message.contains("no functional flow"));
        for needle in fr::FLOW_SHAPES.iter().chain(&["functional.automated"]) {
            assert!(partly.message.contains(needle));
        }
        let none = refusal("Just prose.");
        let lead = "no functional flow can be recognised";
        assert!(none.message.contains(lead));
        assert!(none.fact("recognised").is_none());
    }

    #[test]
    fn test_edge_cases_of_the_candidate_rule() {
        let continuation = format!("{TABLE_HEAD}| A | do | ok |\n| | more | steps |\n");
        check(&refusal(&continuation), "table", 1, &["(empty)"]);
        check(
            &refusal("**A. One.** go\n\n**Step1.** x\n"),
            "bold",
            1,
            &["Step1"],
        );
        assert_eq!(labels("**A. One.** go\n\n**S1:** x\n"), ["A", "S1"]);
        let optional = "**A. One.** go\n\n**Optional, K. Title.** extra\n\n**B. Two.** go\n";
        assert_eq!(labels(optional), ["A", "K", "B"]);
    }

    #[test]
    fn test_what_is_not_refused() {
        let bold = "**A. One.** go\n\n**Expected:** x\n\n**Verify.** y\n\n| case | want |\n| --- | --- |\n\
                    | a b | c |\n\nStep 3. is prose\n\n**B. Two.** go\n";
        assert_eq!(labels(bold), ["A", "B"]);
        assert_eq!(labels("**A. One.** go\n\n**Setup.** z\n\nprose\n"), ["A"]);
        let empty_row = format!("{TABLE_HEAD}| A | do | ok |\n| | | |\n| B | do | ok |\n");
        assert_eq!(labels(&empty_row), ["A", "B"]);
        assert_eq!(
            labels("### A. One\ngo\n\n### Environment, not defects\nnotes\n"),
            ["A"]
        );
        assert_eq!(labels("**AB. word.** x\n\n**B. real.** y\n"), ["B"]);
        let numbered = "1. one\n   continued 12. here\n2. two\n\nA closing 3. paragraph.\n";
        assert_eq!(labels(numbered), ["1", "2"]);
    }
}

mod linked_checklist_test {
    use super::*;

    #[test]
    fn test_a_section_that_only_links_a_repository_file_is_read_from_it() {
        let asked = RefCell::new(Vec::new());
        let reader = |path: &str| {
            asked.borrow_mut().push(path.to_owned());
            let content = "# Checklist\n\n**A. one.** x\n\n**B. two.** y\n";
            Ok((path == "docs/checklist.md").then(|| content.to_owned()))
        };
        let prose = checklist("See [the checklist](docs/checklist.md#top).");
        refused(
            fr::read_flows(&prose, Some(&reader)),
            RefusalKind::ChecklistUnrecognised,
        );
        for body in [
            "[the checklist](docs/checklist.md)",
            "- [the checklist](./docs/../docs/checklist.md#x)",
        ] {
            let flows = fr::read_flows(&checklist(body), Some(&reader)).unwrap();
            assert_eq!(flows.len(), 2);
        }
        assert_eq!(*asked.borrow(), ["docs/checklist.md", "docs/checklist.md"]);
    }

    #[test]
    fn test_a_link_that_cannot_be_a_repository_path_is_refused_without_asking_the_reader() {
        let reader = |path: &str| -> fr::Result<Option<String>> { panic!("asked for {path}") };
        for target in [
            "/etc/passwd",
            "https://example.com/c.md",
            "~/c.md",
            "#anchor",
        ] {
            let answer = fr::read_flows(&checklist(&format!("[x]({target})")), Some(&reader));
            refused(answer, RefusalKind::ChecklistUnrecognised);
        }
        refusal("[x](c.md)");
    }

    #[test]
    fn test_a_linked_file_uses_the_same_rules_including_headings_below_its_title() {
        let content = "# Title\n\n## A. one\nx\n\n## B. two\ny\n";
        let reader = |path: &str| Ok((path == "c.md").then(|| content.to_owned()));
        let flows = fr::read_flows(&checklist("[c](c.md)"), Some(&reader)).unwrap();
        assert_eq!(names(&flows), ["A", "B"]);
    }

    #[test]
    fn test_a_missing_link_is_refused_with_the_containment_wording() {
        let asked = RefCell::new(Vec::new());
        let reader = |path: &str| {
            asked.borrow_mut().push(path.to_owned());
            Ok(None)
        };
        let answer = fr::read_flows(&checklist("[x](missing.md)"), Some(&reader));
        let message = refused(answer, RefusalKind::ChecklistUnrecognised).message;
        assert_eq!(*asked.borrow(), ["missing.md"]);
        assert!(message.contains("resolves from the checklist's own folder"));
        assert!(message.contains("inside the repository"));
    }

    const FLOWS: &str = "**A. one.** x\n\n**B. two.** y\n";

    /// The flows of a repository whose checklist links to `target`. A file of flows lies beside the
    /// repository.
    fn linked(target: &str) -> fr::Result<Vec<Flow>> {
        let dir = Folder::new();
        dir.write("outside.md", FLOWS);
        dir.write("repo/tests/checklist.md", FLOWS);
        dir.write("repo/c.md", FLOWS);
        let candidate = committed(&dir, &format!("[c]({target})"));
        fr::candidate_flows(&candidate, &Interrupts::never())
    }

    #[test]
    fn test_a_link_one_folder_up_is_followed_when_the_join_stays_inside_the_repository() {
        for target in ["../tests/checklist.md", "a/../../c.md"] {
            assert_eq!(names(&linked(target).unwrap()), ["A", "B"]);
        }
    }

    #[test]
    fn test_a_link_that_leaves_the_repository_is_refused_after_the_join() {
        for (target, link) in [
            ("../../outside.md", "../../outside.md"),
            ("a/../../../outside.md", "../../outside.md"),
            ("../..", "../.."),
        ] {
            let refusal = refused(linked(target), RefusalKind::ChecklistUnrecognised);
            assert!(
                refusal.message.contains("inside the repository"),
                "{target}"
            );
            assert_eq!(fact(&refusal, "link"), value(&json!(link)));
        }
    }

    #[test]
    fn an_exception_of_the_reader_passes_through() {
        let broken = || workflow_core::errors::WorkflowError::builtin("OSError", "gone");
        let reader = |_: &str| -> fr::Result<Option<String>> { Err(broken().into()) };
        match fr::read_flows(&checklist("[x](c.md)"), Some(&reader)) {
            Err(ReviewError::Raised(raised)) => assert_eq!(raised.to_string(), "gone"),
            other => panic!("{other:?}"),
        }
    }
}

mod missing_section_test {
    use super::*;

    #[test]
    fn test_the_reason_names_the_heading_to_write_and_lists_near_misses_with_lines() {
        let refusal = refusal_of(
            "# Active\n\n## Functional-review checklist (round 2)\n\n**A. one.** x\n\n\
             ### Review checklist\n\n## Unrelated functional notes\n\n## Checklist\n",
        );
        assert!(refusal.message.contains("'Functional review checklist'"));
        let near = json!([
            {"line": 3, "heading": "Functional-review checklist (round 2)"},
            {"line": 7, "heading": "Review checklist"},
        ]);
        assert_eq!(fact(&refusal, "near_headings"), value(&near));
        assert!(refusal.message.contains("line 3"));
        assert!(!refusal.message.contains("Unrelated") && !refusal.message.contains("'Checklist'"));
    }

    #[test]
    fn test_a_fenced_heading_is_not_listed_and_the_list_is_bounded() {
        let fenced = refusal_of("```\n## Functional checklist\n```\n");
        assert_eq!(fact(&fenced, "near_headings"), value(&json!([])));
        let many: Vec<String> = (0..9).map(|n| format!("## Review checklist {n}")).collect();
        match fact(&refusal_of(&many.join("\n")), "near_headings") {
            Value::List(near) => assert_eq!(near.len(), fr::NEAR_MISS_HEADINGS),
            other => panic!("{other:?}"),
        }
    }
}

mod constants_test {
    use super::*;

    #[test]
    fn test_the_vocabulary() {
        assert_eq!(
            (fr::ACTION_ID, fr::SATISFIED_BY, fr::ROW),
            ("functional.evidence.external", "functional_evidence", "38e")
        );
        let outcomes = ["recorded", "findings", "environment_limited", "unchanged"];
        assert_eq!(fr::OUTCOMES, outcomes);
        assert_eq!(fr::FAULT_GATES.len(), 8);
        assert_eq!(fr::GATES[..8], *fr::FAULT_GATES);
        assert_eq!(fr::GATES[8], fr::GATE_UNCHANGED);
        let unique: std::collections::BTreeSet<_> = fr::GATES.into_iter().collect();
        assert_eq!(unique.len(), 9);
        assert_eq!(fr::ROUND_BOUND, 3);
        assert_eq!(fr::JOB_KIND, "functional_test");
    }

    #[test]
    fn test_the_digest_helpers() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(fr::sha256_bytes(b""), empty);
        let hello = "ce013625030ba8dba906f756967f9e9ca394464a";
        assert_eq!(fr::git_blob_id(b"hello\n"), hello);
        let empty = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
        assert_eq!(fr::git_blob_id(b""), empty);
    }
}

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BLOB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const JOB: &str = "job-123";
const RUN: fr::Run = fr::Run {
    head: HEAD,
    checklist_blob: BLOB,
    job_id: JOB,
};

fn flow(flow_id: &str, label: &str, text: &str) -> Flow {
    Flow {
        flow_id: flow_id.to_owned(),
        label: label.to_owned(),
        text: text.to_owned(),
    }
}

fn three_flows() -> Vec<Flow> {
    vec![
        flow("flow-1", "A", "**A. one.** x"),
        flow("flow-2", "B", "**B. two.** y"),
        flow("flow-3", "C", "**C. three.** z"),
    ]
}

fn names(flows: &[Flow]) -> Vec<&str> {
    flows.iter().map(|flow| flow.label.as_str()).collect()
}

/// The candidate of the repository `repo` in `dir`, whose checklist's section has this body.
fn committed(dir: &Folder, body: &str) -> fr::Candidate {
    dir.write("repo/docs/ACTIVE_MILESTONE.md", checklist(body));
    let repo = dir.0.join("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "x"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    fr::capture_candidate(&repo, &head, None, &Interrupts::never()).unwrap()
}

impl Folder {
    /// An entry with a log of its own in this folder.
    fn entry(&self, flow_id: &str, summary: &str, reason: Option<&str>, log: &str) -> Entry {
        let log_path = self.write(&format!("{flow_id}.log"), log);
        let status = reason.map_or("passed", |_| "failed");
        Entry {
            flow_id: flow_id.to_owned(),
            status: status.to_owned(),
            summary: summary.to_owned(),
            reason: reason.map(str::to_owned),
            log_digest: fr::sha256_file(&log_path).unwrap(),
            log_path,
            log_content: None,
            rerun: None,
        }
    }
}

fn evidence_input(entry: &Entry) -> Value {
    fr::evidence_input(entry, RUN, "2026-10-19T12:00:00Z", "1.17.0")
}

/// Whether the published schema accepts a `functional_evidence` input.
fn matches_schema(document: &Value) -> bool {
    let mut schema: Json =
        serde_json::from_str(include_str!("../src/protocol_schema.json")).unwrap();
    schema["$ref"] = json!("#/$defs/inputs/properties/functional_evidence");
    let schema = Schema::new(value(&schema)).unwrap();
    schema.validate_envelope(document).is_ok()
}

fn is_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

mod validator_test {
    use super::*;

    /// The output folder `out`, beside a file that no log may reach.
    pub struct Output(pub Folder);

    impl Output {
        pub fn new() -> Self {
            let folder = Folder::new();
            folder.write("outside.log", "host file\n");
            folder.write("out/flow-1.log", "log of flow-1\n");
            folder.write("out/flow-2.log", "log of flow-2\n");
            Output(folder)
        }

        pub fn path(&self) -> PathBuf {
            self.0 .0.join("out")
        }

        pub fn results(&self, entries: &Json) {
            self.0.write("out/RESULTS.json", entries.to_string());
        }

        pub fn read(&self) -> fr::Result<Vec<Entry>> {
            fr::validate_results(&self.path(), &three_flows())
        }

        pub fn refused(&self) -> String {
            let refusal = refused(self.read(), RefusalKind::ResultsInvalid);
            assert_eq!(refusal.kind.code(), "results_invalid");
            refusal.message
        }
    }

    pub fn good(changes: Json) -> Json {
        let mut entry =
            json!({"flow_id": "flow-1", "status": "passed", "summary": "ok", "log": "flow-1.log"});
        for (key, value) in changes.as_object().unwrap() {
            entry[key] = value.clone();
        }
        entry
    }

    #[test]
    fn test_a_valid_file_gives_digested_entries() {
        let output = Output::new();
        let failed = json!({"flow_id": "flow-2", "status": "failed", "reason": "defect", "log": "flow-2.log"});
        output.results(&json!([good(json!({})), good(failed)]));
        let entries = output.read().unwrap();
        let seen: Vec<_> = entries
            .iter()
            .map(|e| (&*e.flow_id, &*e.status, e.reason.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("flow-1", "passed", None),
                ("flow-2", "failed", Some("defect"))
            ]
        );
        assert_eq!(entries[0].log_digest, fr::sha256_bytes(b"log of flow-1\n"));
        assert_eq!(entries[0].log_path, output.path().join("flow-1.log"));
        assert!(entries[0].log_content.is_none());
    }

    #[test]
    fn test_every_structural_fault_is_refused() {
        let output = Output::new();
        output.refused();
        output.0.write("out/RESULTS.json", "{nope");
        output.refused();
        let outside = output.0 .0.join("outside.log");
        let mut short = good(json!({}));
        short.as_object_mut().unwrap().remove("summary");
        for document in [
            json!({"flow_id": "flow-1"}),
            json!(["flow-1"]),
            json!([good(json!({"extra": 1}))]),
            json!([short]),
            json!([good(json!({})), good(json!({}))]),
            json!([good(json!({"flow_id": "flow-9"}))]),
            json!([good(json!({"status": "skipped"}))]),
            json!([good(json!({"status": "failed"}))]),
            json!([good(json!({"status": "failed", "reason": "flaky"}))]),
            json!([good(json!({"reason": "defect"}))]),
            json!([good(json!({"summary": 3}))]),
            json!([good(json!({"log": "../outside.log"}))]),
            json!([good(json!({"log": outside.to_str()}))]),
            json!([good(json!({"log": "nope.log"}))]),
            json!([good(json!({"log": "."}))]),
            json!([good(json!({"log": null}))]),
        ] {
            output.results(&document);
            output.refused();
        }
    }

    #[test]
    fn test_a_duplicate_json_key_is_refused() {
        let output = Output::new();
        let text = r#"[{"flow_id": "flow-1", "flow_id": "flow-2", "status": "passed", "summary": "s", "log": "x"}]"#;
        output.0.write("out/RESULTS.json", text);
        assert!(output.refused().contains("duplicate"));
    }

    /// An `open` that met the link would fail with another text.
    #[test]
    fn test_a_log_symlink_outside_or_inside_the_folder_is_refused_and_never_opened() {
        let output = Output::new();
        symlink("../outside.log", output.path().join("link-out.log")).unwrap();
        symlink("flow-1.log", output.path().join("link-in.log")).unwrap();
        for name in ["link-out.log", "link-in.log"] {
            output.results(&json!([good(json!({ "log": name }))]));
            assert!(output
                .refused()
                .ends_with("is, or passes through, a symlink"));
        }
    }

    #[test]
    fn test_a_log_through_a_symlinked_directory_is_refused() {
        let output = Output::new();
        symlink("..", output.path().join("dir")).unwrap();
        output.results(&json!([good(json!({"log": "dir/outside.log"}))]));
        assert!(output.refused().contains("symlink"));
    }

    #[test]
    fn test_a_results_file_symlink_is_refused_with_its_target_never_opened() {
        let output = Output::new();
        let target = json!([good(json!({}))]).to_string();
        output.0.write("elsewhere.json", target);
        for target in ["../elsewhere.json", "../absent.json"] {
            let link = output.path().join("RESULTS.json");
            let _ = fs::remove_file(&link);
            symlink(target, &link).unwrap();
            assert!(output
                .refused()
                .ends_with("is, or passes through, a symlink"));
        }
    }

    #[test]
    fn test_a_fifo_log_is_refused_without_blocking() {
        let output = Output::new();
        let made = Command::new("mkfifo")
            .arg(output.path().join("pipe.log"))
            .status();
        assert!(made.unwrap().success());
        output.results(&json!([good(json!({"log": "pipe.log"}))]));
        assert!(output.refused().contains("not a regular file"));
    }

    #[test]
    fn test_an_oversized_results_file_is_refused() {
        let output = Output::new();
        let text = format!("[{}]", " ".repeat(fr::MAX_RESULTS_BYTES + 1));
        output.0.write("out/RESULTS.json", text);
        assert!(output.refused().contains("larger"));
    }
}

mod not_run_test {
    use super::*;

    #[test]
    fn test_a_flow_left_out_is_a_failed_environment_entry_with_a_valid_digest() {
        let folder = Folder::new();
        let log_dir = folder.0.join("controller-logs");
        let entries = [folder.entry("flow-2", "s", None, "flow-2\n")];
        let completed = fr::complete_entries(&log_dir, &three_flows(), &entries, false, JOB, None);
        let ids: Vec<_> = completed.iter().map(|entry| &*entry.flow_id).collect();
        assert_eq!(ids, ["flow-1", "flow-2", "flow-3"]);
        let left = &completed[0];
        assert_eq!(
            (&*left.status, left.reason.as_deref()),
            ("failed", Some("environment"))
        );
        assert_eq!(
            left.summary,
            "not run: the tester left this flow out of the results file"
        );
        assert_eq!(left.log_path, log_dir.join("flow-1.not-run.log"));
        let content = left.log_content.as_deref().unwrap();
        assert_eq!(left.log_digest, fr::sha256_bytes(content));
        assert!(is_sha256(&left.log_digest));
        assert!(std::str::from_utf8(content).unwrap().contains(JOB));
        assert_eq!(completed[1], entries[0]);
        assert!(!log_dir.exists());
    }

    #[test]
    fn test_a_timeout_names_itself_and_the_setting() {
        let flows = &three_flows()[..1];
        let log = |timed_out| {
            let folder = Path::new("logs");
            let completed = fr::complete_entries(folder, flows, &[], timed_out, JOB, Some(900));
            let content = completed[0].log_content.clone().unwrap();
            (
                completed[0].summary.clone(),
                String::from_utf8(content).unwrap(),
            )
        };
        let (summary, text) = log(true);
        assert_eq!(summary, "not run: the tester ended at the timeout");
        assert!(text.contains("functional.timeout_seconds: 900"));
        assert!(!log(false).1.contains("timeout_seconds"));
    }

    #[test]
    fn test_the_entry_is_a_well_formed_evidence_document_not_malformed() {
        let flows = &three_flows()[..1];
        let completed = fr::complete_entries(Path::new("logs"), flows, &[], false, JOB, None);
        let document = evidence_input(&completed[0]);
        assert!(matches_schema(&document));
        let reason = document
            .get("summary")
            .and_then(|summary| summary.get("reason"));
        assert_eq!(reason, Some(&value(&json!("environment"))));
    }

    #[test]
    fn test_the_outcome_of_the_entries() {
        let folder = Folder::new();
        let passed = folder.entry("flow-1", "s", None, "");
        let defect = folder.entry("flow-2", "s", Some("defect"), "");
        let environment = folder.entry("flow-3", "s", Some("environment"), "");
        assert_eq!(fr::outcome_of(std::slice::from_ref(&passed)), fr::RECORDED);
        assert_eq!(
            fr::outcome_of(&[passed.clone(), environment.clone()]),
            fr::ENVIRONMENT_LIMITED
        );
        assert_eq!(fr::outcome_of(&[passed, defect, environment]), fr::FINDINGS);
    }
}

mod summary_bound_test {
    use super::validator_test::{good, Output};
    use super::*;

    fn entry(summary: &str) -> Entry {
        let output = Output::new();
        let changes = json!({"status": "failed", "reason": "defect", "summary": summary});
        output.results(&json!([good(changes)]));
        output.read().unwrap().remove(0)
    }

    #[test]
    fn test_a_summary_at_the_limit_is_kept_byte_for_byte() {
        let summary = "\u{e9}".repeat(fr::SUMMARY_LIMIT);
        assert_eq!(entry(&summary).summary, summary);
    }

    #[test]
    fn test_one_character_over_is_cut_with_a_marker_naming_the_omitted_count() {
        let bounded = entry(&"a".repeat(fr::SUMMARY_LIMIT + 1)).summary;
        let kept = "a".repeat(fr::SUMMARY_LIMIT);
        assert_eq!(bounded, format!("{kept}[... 1 character omitted]"));
        let long = entry(&"b".repeat(fr::SUMMARY_LIMIT + 4000)).summary;
        assert!(long.contains("4000 characters omitted"));
        assert!(long.len() < fr::SUMMARY_LIMIT + 100);
    }

    #[test]
    fn test_the_findings_text_and_the_evidence_record_carry_the_bounded_string() {
        let long = "secret ".repeat(1000);
        let output = Output::new();
        let changes = json!({"status": "failed", "reason": "defect", "summary": long});
        output.results(&json!([good(changes)]));
        let entry = output.read().unwrap().remove(0);
        let kept = entry.summary.split("[...").next().unwrap();
        assert_eq!(kept.len(), fr::SUMMARY_LIMIT);
        let document = evidence_input(&entry);
        let text = document
            .get("summary")
            .and_then(|summary| summary.get("text"));
        assert_eq!(text, Some(&Value::Str(entry.summary.clone())));
        let summary = format!("Tester summary: {}", entry.summary);
        let findings = fr::findings_text(&[entry], &three_flows(), RUN)
            .unwrap()
            .unwrap();
        assert!(findings.contains(&summary) && !findings.contains(&long));
    }

    #[test]
    fn test_the_log_digest_is_the_digest_of_the_untouched_log() {
        let entry = entry(&"c".repeat(fr::SUMMARY_LIMIT * 3));
        assert_eq!(entry.log_digest, fr::sha256_bytes(b"log of flow-1\n"));
    }

    #[test]
    fn test_a_non_string_summary_is_still_refused() {
        let output = Output::new();
        output.results(&json!([good(json!({"summary": ["x".repeat(5000)]}))]));
        assert!(output.refused().contains("summary is not a string"));
    }
}

mod evidence_input_test {
    use super::*;

    #[test]
    fn test_the_document_matches_the_vendored_schema() {
        let folder = Folder::new();
        for reason in [None, Some("defect")] {
            let document = evidence_input(&folder.entry("flow-1", "s", reason, "output\n"));
            assert!(matches_schema(&document));
            let Value::Dict(mut fields) = document else {
                panic!("no object");
            };
            fields.retain(|(key, _)| key != "log_digest");
            assert!(!matches_schema(&Value::Dict(fields)));
        }
    }

    #[test]
    fn test_the_fields() {
        let folder = Folder::new();
        let failed = folder.entry("flow-2", "it broke", Some("defect"), "output\n");
        let expected = json!({
            "flow_id": "flow-2", "status": "failed", "head": HEAD, "ran_at": "2026-10-19T12:00:00Z",
            "summary": {"text": "it broke", "checklist_blob": BLOB, "reason": "defect"},
            "log_digest": failed.log_digest, "run_ref": format!("controller:{JOB}"),
            "reporter": "workflow-controller 1.17.0",
        });
        assert_eq!(evidence_input(&failed), value(&expected));
        let passed = evidence_input(&folder.entry("flow-1", "it works", None, "output\n"));
        let summary = json!({"text": "it works", "checklist_blob": BLOB});
        assert_eq!(passed.get("summary"), Some(&value(&summary)));
    }

    /// Against the fields of the Workflow's recorder in this repository.
    #[test]
    fn test_the_document_has_the_fields_the_vendored_recorder_checks() {
        let folder = Folder::new();
        let document = evidence_input(&folder.entry("flow-1", "s", None, "output\n"));
        let Value::Dict(fields) = &document else {
            panic!("no object");
        };
        let fields: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            fields,
            workflow_core::gate_policy_constants::_FUNCTIONAL_FIELDS
        );
        match document.get("log_digest") {
            Some(Value::Str(digest)) => assert!(is_sha256(digest)),
            other => panic!("{other:?}"),
        }
    }
}

mod findings_text_test {
    use super::*;

    fn entries(folder: &Folder, defect_log: &str) -> Vec<Entry> {
        vec![
            folder.entry("flow-1", "fine", None, "fine\n"),
            folder.entry("flow-2", "wrong count", Some("defect"), defect_log),
            folder.entry(
                "flow-3",
                "needs the network",
                Some("environment"),
                "no network\n",
            ),
        ]
    }

    fn text_of(defect_log: &str, run: fr::Run) -> String {
        let folder = Folder::new();
        let entries = entries(&folder, defect_log);
        fr::findings_text(&entries, &three_flows(), run)
            .unwrap()
            .unwrap()
    }

    const LOG: &str = "line\nFAILED: expected 3 got 4\n";

    #[test]
    fn test_only_defect_flows_are_findings() {
        let text = text_of(LOG, RUN);
        for needle in [
            "## flow-2 (B): failed",
            "Tester summary: wrong count",
            "FAILED: expected 3 got 4",
        ] {
            assert!(text.contains(needle));
        }
        for other in ["flow-1", "flow-3", "needs the network"] {
            assert!(!text.contains(other));
        }
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn test_no_findings_when_every_failure_is_environment() {
        let folder = Folder::new();
        let mut entries = entries(&folder, LOG);
        entries.remove(1);
        let findings = |entries: &[Entry]| fr::findings_text(entries, &three_flows(), RUN).unwrap();
        assert_eq!(findings(&entries), None);
        assert_eq!(findings(&[]), None);
    }

    #[test]
    fn test_the_header_names_the_head_the_blob_and_the_run() {
        let text = text_of(LOG, RUN);
        let lines: Vec<&str> = text.lines().take(6).collect();
        assert_eq!(lines[0], "# Functional review findings (automated tester)");
        for line in [
            format!("Tested head: {HEAD}"),
            format!("Checklist blob: {BLOB}"),
            format!("Run: controller:{JOB}"),
        ] {
            assert!(lines.contains(&&*line));
        }
    }

    #[test]
    fn test_identical_failure_text_at_two_heads_gives_two_different_files() {
        let at = |head, job_id| {
            let run = fr::Run {
                head,
                job_id,
                ..RUN
            };
            text_of(LOG, run)
        };
        assert_ne!(at("1", "job-1"), at("2", "job-2"));
        assert_eq!(at("1", "job-1"), at("1", "job-1"));
    }

    #[test]
    fn test_a_backtick_run_in_the_log_cannot_close_the_excerpt_fence() {
        let text = text_of("before\n```\ninjected\n```\n", RUN);
        assert!(text.contains("````text\nbefore\n```\ninjected\n```\n````\n"));
    }

    #[test]
    fn test_the_excerpt_is_the_tail_of_the_log() {
        let folder = Folder::new();
        let entries = entries(&folder, &format!("{}TAIL", "x".repeat(5000)));
        let excerpt = fr::log_excerpt(&entries[1], fr::LOG_EXCERPT_CHARS).unwrap();
        assert_eq!(excerpt.len(), fr::LOG_EXCERPT_CHARS);
        assert!(excerpt.ends_with("TAIL"));
    }

    #[test]
    fn test_the_text_is_in_the_shape_the_apply_command_reads() {
        let command =
            include_str!("../../../../payload/.claude/commands/apply-functional-review.md");
        assert!(command.contains("FUNCTIONAL_REVIEW.md"));
        assert!(command.contains("Classify each finding"));
        let text = text_of(LOG, RUN);
        let sections: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("## "))
            .collect();
        assert_eq!(sections, ["## flow-2 (B): failed"]);
    }
}

mod writable_locations_test {
    use super::*;

    fn derive(gitignore: &str, manifest: &[&str]) -> (Vec<String>, Vec<fr::RefusedPattern>) {
        let manifest: Vec<String> = manifest.iter().map(|path| (*path).to_owned()).collect();
        fr::derive_writable_locations(gitignore, &manifest)
    }

    /// The Controller's own `.gitignore`, with some paths of its manifest.
    #[test]
    fn test_this_repository_s_gitignore() {
        let text = "__pycache__/\n*.py[cod]\n.venv/\n.idea/\n.vscode/\n\n# managed\n.ai-review/\n__pycache__/\n\
                    *.pyc\n\n.claude/settings.local.json\n\n.controller/\nbuild/\ndist/\n*.egg-info/\n\
                    controller/BUILD_INFO.json\n";
        let manifest = [
            ".claude/commands/a.md",
            ".gitignore",
            "controller/a.py",
            "tools/build.py",
        ];
        let (admitted, refused) = derive(text, &manifest);
        let expected = [
            "__pycache__",
            ".venv",
            ".idea",
            ".vscode",
            ".ai-review",
            ".controller",
            "build",
            "dist",
        ];
        assert_eq!(admitted, expected);
        let patterns: Vec<&str> = refused.iter().map(|item| &*item.pattern).collect();
        let expected = [
            "*.py[cod]",
            "*.pyc",
            ".claude/settings.local.json",
            "*.egg-info/",
            "controller/BUILD_INFO.json",
        ];
        assert_eq!(patterns, expected);
    }

    #[test]
    fn test_refusals_carry_their_reason() {
        let text =
            "!keep/\n*.log\nfile.txt\nsub/dir/\n.git/\n/a/b/\nq?/\nw[ab]/\ne\\ /\nREADME.md/\n";
        let (admitted, refused) = derive(text, &["controller/a.py", "README.md"]);
        assert!(admitted.is_empty());
        for (pattern, needle) in [
            ("!keep/", "a negation"),
            ("*.log", "a glob"),
            ("q?/", "a glob"),
            ("w[ab]/", "a glob"),
            ("e\\ /", "a glob"),
            ("file.txt", "file pattern"),
            ("sub/dir/", "single directory"),
            ("/a/b/", "single directory"),
            (".git/", ".git"),
            ("README.md/", "tracked"),
        ] {
            let item = refused.iter().find(|item| item.pattern == pattern).unwrap();
            assert!(item.reason.contains(needle), "{item:?}");
        }
    }

    #[test]
    fn test_a_leading_slash_is_admitted_and_comments_and_blanks_are_skipped() {
        let (admitted, refused) = derive("# comment\n\n/out/\nout/\ncache/   \n", &["a.py"]);
        assert_eq!(admitted, ["out", "cache"]);
        assert!(refused.is_empty());
    }

    #[test]
    fn test_a_directory_that_holds_a_manifest_path_is_refused() {
        let (admitted, refused) = derive("src/\nbuild/\n", &["src/main.py", "buildx/y.py"]);
        assert_eq!(admitted, ["build"]);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].pattern, "src/");
    }

    /// The function takes texts, not a path.
    #[test]
    fn test_the_derivation_reads_only_what_it_is_given() {
        assert_eq!(derive("a/\n", &[]).0, ["a"]);
    }
}

/// Without the tests of the stop texts and of the Codex bridge, which are not ported.
mod prompt_test {
    use super::*;

    fn prompt(writable: &[&str], refused: &[(&str, &str)], limits: &[&str]) -> String {
        let writable: Vec<String> = writable.iter().map(|name| (*name).to_owned()).collect();
        let refused = refused.iter().map(|(pattern, reason)| fr::RefusedPattern {
            pattern: (*pattern).to_owned(),
            reason: (*reason).to_owned(),
        });
        let sandbox = fr::PromptFacts {
            clone_dir: Path::new("/sb/clone"),
            output_dir: Path::new("/sb/out"),
            head: HEAD,
            checklist_blob: BLOB,
            writable: &writable,
            refused: &refused.collect::<Vec<_>>(),
            timeout_seconds: 3600,
            limits,
        };
        fr::tester_prompt(&three_flows(), &sandbox)
    }

    fn usual() -> String {
        prompt(
            &["build", "dist"],
            &[("*.pyc", "a glob")],
            &fr::SANDBOX_LIMITS,
        )
    }

    #[test]
    fn test_without_limits_the_text_is_what_it_was_before_the_keyword() {
        let refused = [fr::RefusedPattern {
            pattern: "*.pyc".to_owned(),
            reason: "a glob".to_owned(),
        }];
        let sandbox = fr::PromptFacts {
            clone_dir: Path::new("/c"),
            output_dir: Path::new("/o"),
            head: "h",
            checklist_blob: "b",
            writable: &["build".to_owned()],
            refused: &refused,
            timeout_seconds: 60,
            limits: &fr::SANDBOX_LIMITS,
        };
        let text = fr::tester_prompt(&[flow("flow-1", "A", "Run it.")], &sandbox);
        let digest = "04e39b4f2d8851ed76a1c8fbd32984246dae5347061778b3cb6b6ec2012c95f1";
        assert_eq!(fr::sha256_bytes(text.as_bytes()), digest);
    }

    #[test]
    fn test_given_limits_replace_the_sandbox_limits() {
        let text = prompt(&[], &[], &["only this limit"]);
        assert!(text.contains("- only this limit") && !text.contains(fr::SANDBOX_LIMITS[0]));
    }

    #[test]
    fn test_it_carries_the_flows_the_format_and_the_locations() {
        let text = usual();
        for flow in three_flows() {
            let title = format!("### {} (checklist label {})", flow.flow_id, flow.label);
            assert!(text.contains(&title) && text.contains(&flow.text));
        }
        for needle in [
            "/sb/clone",
            "/sb/out",
            HEAD,
            BLOB,
            "RESULTS.json",
            "build/, dist/",
            "`*.pyc` (a glob)",
            "3600 seconds",
            "\"status\": \"passed\" | \"failed\"",
            "`reason`",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
    }

    #[test]
    fn test_it_states_the_sandbox_limits_and_the_copy_rule() {
        let text = usual();
        let rules = [
            "cp -a",
            "No flow edits product source",
            "never `defect`",
            "Never choose flow ids",
        ];
        for needle in fr::SANDBOX_LIMITS.iter().chain(&rules) {
            assert!(text.contains(needle), "{needle}");
        }
    }

    #[test]
    fn test_none_is_said_when_nothing_is_writable_or_refused() {
        let text = prompt(&[], &[], &fr::SANDBOX_LIMITS);
        assert!(text.contains("each a link to a folder outside the clone: none\n"));
        assert!(text.contains("(so a flow that writes there is `environment`): none\n"));
    }

    #[test]
    fn test_the_note_tells_the_writer_the_block_convention() {
        let note = fr::sandbox_limits_note();
        let convention = [
            "```host-rerun",
            "```host-setup",
            "one command per line",
            "never run by the Controller",
            "a table row cannot hold a block",
            "three spaces of indentation or less",
        ];
        for needle in fr::SHARED_SANDBOX_LIMITS.iter().chain(&convention) {
            assert!(note.contains(needle), "{needle}");
        }
        assert_eq!(fr::SHARED_SANDBOX_LIMITS, &fr::SANDBOX_LIMITS[..6]);
        assert!(fr::SANDBOX_LIMITS[6..]
            .iter()
            .all(|limit| !note.contains(limit)));
    }
}

/// A fenced block of `kind`, each line with `indent`.
fn fenced(lines: &[&str], kind: &str, fence: &str, indent: &str) -> String {
    let close = &fence[..1].repeat(fence.len());
    let mut all = vec![format!("{indent}{fence}{kind}")];
    all.extend(lines.iter().map(|line| format!("{indent}{line}")));
    all.push(format!("{indent}{close}"));
    all.join("\n")
}

fn rerun(lines: &[&str]) -> String {
    fenced(lines, "host-rerun", "```", "")
}

mod host_commands_test {
    use super::*;

    fn commands(text: &str) -> Vec<String> {
        fr::host_commands(&flow("flow-1", "1", text))
    }

    fn all_commands(body: &str) -> Vec<Vec<String>> {
        read(body).iter().map(fr::host_commands).collect()
    }

    const NONE: [&str; 0] = [];

    #[test]
    fn test_one_block_gives_its_lines_in_order_wherever_it_stands_in_the_flow() {
        let two = ["first", "second; echo rc=$?"];
        assert_eq!(commands(&rerun(&two)), two);
        for text in [
            format!("Look. Expected: ok.\n\n{}", rerun(&["a"])),
            format!("{}\n\nExpected: ok.", rerun(&["a"])),
            fenced(&["a"], "host-rerun", "````", ""),
            fenced(&["a"], "host-rerun", "```", "   "),
        ] {
            assert_eq!(commands(&text), ["a"]);
        }
    }

    #[test]
    fn test_blank_and_comment_lines_are_skipped_and_an_indented_command_is_stripped() {
        let block = rerun(&["# note", "", "   # indented note", "  a  ", "\tb"]);
        assert_eq!(commands(&block), ["a", "b"]);
    }

    /// More prose stands in the case `c16-host-commands`.
    #[test]
    fn test_prose_declares_no_command_alone_and_never_beside_a_block() {
        for text in [
            "Run `true`. Aside: a ` tick. Expected: Run `rm x` never.",
            "Run `true`. Use ``` carefully. Expected: Run `false` fails.",
            "Run `true`.\nExpected: exit 0\nRun `false`.",
            "Run `true`.\n  Run `false`.\n\t- Run `third`.",
            "| 1 | Run `true` | Expected: ok |\n| 2 | Run `false` | ok |",
            "Run `true`. Expected: ok\n**Run `false`.**",
        ] {
            let block = rerun(&["blockcmd"]);
            assert_eq!(commands(text), NONE);
            assert_eq!(commands(&format!("{text}\n\n{block}")), ["blockcmd"]);
            assert_eq!(commands(&format!("{block}\n\n{text}")), ["blockcmd"]);
        }
    }

    #[test]
    fn test_a_flow_that_is_not_a_well_formed_block_has_no_command() {
        for text in [
            format!("{}\n\n{}", rerun(&["a"]), rerun(&["b"])),
            "```host-rerun\na\n".to_owned(),
            rerun(&["a \\", "b"]),
            rerun(&[]),
            rerun(&["# a", ""]),
            fenced(&["a"], "host-rerun", "~~~", ""),
            fenced(&["a"], "host-rerun extra", "```", ""),
            fenced(&["a"], "Host-Rerun", "```", ""),
            fenced(&["a"], "host-rerun", "```", "    "),
            "\t```host-rerun\na\n```".to_owned(),
            fenced(&[&rerun(&["a"])], "text", "````", ""),
            "````host-rerun\na\n```".to_owned(),
            "```host-rerun\na\n```text\n".to_owned(),
        ] {
            assert_eq!(commands(&text), NONE, "{text}");
        }
    }

    #[test]
    fn test_a_near_miss_fence_anywhere_in_the_flow_makes_it_not_rerunnable_beside_a_good_block() {
        let good = rerun(&["good"]);
        for miss in [
            &*fenced(&["x"], "host-rerun", "~~~", ""),
            &*fenced(&["x"], "Host-Rerun", "```", ""),
            &*fenced(&["x"], "host-rerun extra", "```", ""),
            &*fenced(&["x"], "host-rerun", "```", "    "),
            "\t```host-rerun\nx\n```",
            &*fenced(&["x"], "a host-rerun", "```", ""),
            "- ```host-rerun\n  x\n  ```",
            "1. ```host-rerun\n   x\n   ```",
            "> ```host-rerun\n> x\n> ```",
            "   - ```host-rerun\n     x\n     ```",
        ] {
            assert_eq!(commands(&format!("{good}\n\n{miss}")), NONE, "{miss}");
            assert_eq!(commands(&format!("{miss}\n\n{good}")), NONE, "{miss}");
        }
    }

    #[test]
    fn test_a_foreign_fence_left_open_hides_no_block() {
        let (good, hidden) = (rerun(&["true"]), rerun(&["false"]));
        for text in [
            format!("{good}\n\n```text\nnote\n\n{hidden}"),
            format!("{good}\n\n~~~text\nnote\n\n{hidden}"),
            format!("~~~text\nnote\n\n{hidden}"),
            format!(
                "{good}\n\n````text\nnote\n\n{}",
                fenced(&["false"], "host-rerun", "`````", "")
            ),
            rerun(&["a", "```"]),
        ] {
            assert_eq!(commands(&text), NONE, "{text}");
        }
        let closed = fenced(&["```", "b"], "text", "````", "");
        assert_eq!(commands(&format!("{good}\n\n{closed}")), ["true"]);
    }

    #[test]
    fn test_a_block_shown_inside_a_longer_outer_fence_is_an_example_not_a_near_miss() {
        let inner = fenced(&["example"], "host-rerun", "~~~", "");
        let example = fenced(&[&inner], "text", "````", "");
        let text = format!("{example}\n\n{}", rerun(&["real"]));
        assert_eq!(commands(&text), ["real"]);
    }

    #[test]
    fn test_a_line_that_can_swallow_what_follows_makes_the_flow_not_rerunnable() {
        for line in [
            "true  # a trailing comment",
            "echo 'a # b'",
            "echo $#",
            "echo ${#v}",
            "curl http://x/y#frag",
            "cat <<EOF",
            "cat <<<word",
            "true &&",
            "true ||",
            "true |",
            "true &",
            "exit 0",
            "return 0",
            "exit",
            "exit; true",
        ] {
            assert_eq!(commands(&rerun(&["first", line])), NONE, "{line}");
        }
        for line in [
            "exiting soon",
            "return-value-check",
            "echo exit",
            "a && b",
            "a | b",
        ] {
            assert_eq!(commands(&rerun(&[line])), [line]);
        }
    }

    #[test]
    fn test_a_block_is_read_from_its_own_flow_only_in_each_of_the_four_shapes() {
        let indented = |line| fenced(&[line], "host-rerun", "```", "   ");
        let (a, b) = (rerun(&["cmd-a"]), rerun(&["cmd-b"]));
        let (a3, b3) = (indented("cmd-a"), indented("cmd-b"));
        let nothing = "Nothing.".to_owned();
        for (b, b3, second) in [(b, b3, vec!["cmd-b"]), (nothing.clone(), nothing, vec![])] {
            for body in [
                format!("**A. one.** Look.\n\n{a}\n\n**B. two.** Look.\n\n{b}"),
                format!("### A. one\n\n{a}\n\n### B. two\n\nText.\n\n{b}"),
                format!("1. First.\n\n{a3}\n\n2. Second.\n\n   {}", b3.trim_start()),
                format!("1. First.\n{a}\n2. Second.\n{b}"),
            ] {
                assert_eq!(
                    all_commands(&body),
                    [vec!["cmd-a"], second.clone()],
                    "{body}"
                );
            }
        }
    }

    #[test]
    fn test_a_near_miss_in_another_flow_does_not_stop_this_one() {
        let miss = fenced(&["x"], "host-rerun", "~~~", "");
        let good = rerun(&["cmd-a"]);
        let body = format!("**A. one.** Look.\n\n{good}\n\n**B. two.** Look.\n\n{miss}");
        assert_eq!(all_commands(&body), [vec!["cmd-a"], vec![]]);
    }

    #[test]
    fn test_a_table_row_flow_has_no_block() {
        let body = format!("{TABLE_HEAD}| A | Run `true` | ok |\n| B | `host-rerun` | ok |");
        assert_eq!(all_commands(&body), [NONE, NONE]);
    }

    #[test]
    fn test_the_body_drops_exactly_one_trailing_echo_and_refuses_one_inside() {
        for (command, body) in [
            ("false; echo rc=$?", Some("false")),
            ("true;echo rc=$?  ", Some("true")),
            ("make test", Some("make test")),
            ("a; echo rc=$?; b", None),
            ("; echo rc=$?", None),
        ] {
            assert_eq!(fr::host_command_body(command), body);
        }
    }
}

/// Without the tests that read the setup of a captured candidate, which is not ported.
mod host_setup_test {
    use super::*;

    fn setup(body: &str) -> Option<Vec<String>> {
        fr::host_setup(&checklist(body), None).unwrap()
    }

    fn block(lines: &[&str]) -> String {
        fenced(lines, "host-setup", "```", "")
    }

    #[test]
    fn test_one_block_gives_its_lines_wherever_it_stands_in_the_section() {
        let lines = ["export P=$PWD", "cd sub"];
        let flow = format!("**A. one.** Look.\n\n{}", rerun(&["cmd-a"]));
        assert_eq!(
            setup(&format!("{}\n\n{flow}", block(&lines))).unwrap(),
            lines
        );
        assert_eq!(
            setup(&format!("{flow}\n\n{}", block(&lines))).unwrap(),
            lines
        );
    }

    #[test]
    fn test_no_setup_text_gives_an_empty_tuple_and_an_empty_block_gives_one_too() {
        assert_eq!(setup("**A. one.** Look."), Some(vec![]));
        assert_eq!(
            setup(&format!("{}\n\n**A. one.** x", block(&[]))),
            Some(vec![])
        );
        assert_eq!(
            setup("**Setup:** `export P=1`.\n\n**A. one.** x"),
            Some(vec![])
        );
    }

    #[test]
    fn test_a_setup_that_is_not_well_formed_is_none() {
        for text in [
            format!("{}\n\n{}", block(&["a"]), block(&["b"])),
            block(&["a \\"]),
            block(&["export A=1  # fixture"]),
            block(&["cat <<EOF"]),
            block(&["exit 0"]),
            block(&["true &&"]),
            format!("```text\nnote\n\n{}", block(&["a"])),
            format!("~~~text\nnote\n\n{}", block(&["a"])),
            fenced(&["a"], "Host-Setup", "```", ""),
            "> ```host-setup\n> a\n> ```".to_owned(),
        ] {
            assert_eq!(setup(&format!("{text}\n\n**A. one.** x")), None, "{text}");
            assert_eq!(setup(&format!("**A. one.** x\n\n{text}")), None, "{text}");
        }
    }

    #[test]
    fn test_a_near_miss_setup_fence_is_none_beside_a_good_flow_block() {
        for miss in [
            fenced(&["a"], "host-setup", "~~~", ""),
            fenced(&["a"], "Host-Setup", "```", ""),
            fenced(&["a"], "host-setup extra", "```", ""),
            fenced(&["a"], "host-setup", "```", "    "),
            "- ```host-setup\n  a\n  ```".to_owned(),
            "> ```host-setup\n> a\n> ```".to_owned(),
        ] {
            let flow = format!("**A. one.** x\n\n{}", rerun(&["cmd"]));
            assert_eq!(setup(&format!("{miss}\n\n{flow}")), None, "{miss}");
            assert_eq!(setup(&format!("{flow}\n\n{miss}")), None, "{miss}");
        }
    }

    #[test]
    fn test_a_block_outside_the_section_is_not_read_and_a_near_miss_there_is_not_either() {
        let near_miss = fenced(&["x"], "host-setup", "~~~", "");
        let text = format!(
            "# Active\n\n{}\n\n{near_miss}\n\n## Functional review checklist\n\n**A. one.** x\n\n## Next\n\n{}\n",
            block(&["old"]),
            block(&["later"])
        );
        assert_eq!(fr::host_setup(&text, None).unwrap(), Some(vec![]));
    }

    #[test]
    fn test_candidate_setup_reads_the_linked_files_block_from_the_real_tree() {
        let never = Interrupts::never();
        let dir = Folder::new();
        let own = block(&["export P=1"]);
        let linked = format!("**A. one.** x\n\n{own}\n\n{}", rerun(&["cmd"]));
        dir.write("repo/docs/c.md", linked);
        let candidate = committed(&dir, "[c](c.md)");
        let setup = fr::candidate_setup(&candidate, &never).unwrap();
        assert_eq!(setup.unwrap(), ["export P=1"]);
        let flows = fr::candidate_flows(&candidate, &never).unwrap();
        assert_eq!(flows.len(), 1);
        assert_eq!(fr::host_commands(&flows[0]), ["cmd"]);

        let dir = Folder::new();
        dir.write("repo/docs/c.md", "**A. one.** x\n");
        let candidate = committed(&dir, "[c](c.md)");
        assert_eq!(
            fr::candidate_setup(&candidate, &never).unwrap(),
            Some(vec![])
        );

        let dir = Folder::new();
        let candidate = committed(&dir, &format!("{own}\n\n**A. one.** x"));
        let setup = fr::candidate_setup(&candidate, &never).unwrap();
        assert_eq!(setup.unwrap(), ["export P=1"]);
    }

    #[test]
    fn test_candidate_setup_raises_like_candidate_flows_when_the_checklist_cannot_be_read() {
        let dir = Folder::new();
        let mut candidate = committed(&dir, "[c](c.md)");
        let check = |candidate: &fr::Candidate| {
            let answer = fr::candidate_setup(candidate, &Interrupts::never());
            refused(answer, RefusalKind::ChecklistUnrecognised);
        };
        check(&candidate);
        candidate.manifest.clear();
        check(&candidate);
        let dir = Folder::new();
        let mut candidate = committed(&dir, "x");
        dir.write("repo/docs/ACTIVE_MILESTONE.md", "# Active\n\nnothing\n");
        let repo = &candidate.repo_root;
        git(repo, &["commit", "-q", "-a", "-m", "none"]);
        candidate = fr::capture_candidate(repo, "HEAD", None, &Interrupts::never()).unwrap();
        check(&candidate);
    }

    #[test]
    fn test_a_missing_section_raises() {
        refused(
            fr::host_setup("# Active\n\nnothing\n", None),
            RefusalKind::ChecklistUnrecognised,
        );
    }
}

mod stops {
    use super::*;

    fn text(code: &str, detail: &str, host_rerun: Option<Json>) -> String {
        let host_rerun = host_rerun.map(|report| value(&report));
        let facts = fr::StopFacts {
            detail,
            flows: &["flow-1"],
            host_rerun: host_rerun.as_ref(),
            ..fr::StopFacts::default()
        };
        fr::gate_text(code, &facts).unwrap()
    }

    #[test]
    fn test_the_shapes_and_the_stop_name_the_spelling() {
        let stop = text(fr::GATE_CHECKLIST_UNRECOGNISED, "x", None);
        assert!(stop.contains("`**Flow K: ...`"));
        assert!(stop.contains("bold `**Flow` line no shape reads"));
    }

    #[test]
    fn test_the_flows_not_runnable_stop_names_the_launcher_and_how_to_record_the_flow() {
        let stop = text(fr::GATE_FLOWS_NOT_RUNNABLE, "d", None);
        assert!(stop.contains("PID-namespace launcher (`unshare`)"));
        assert!(stop.contains(
            "Run those flows by hand on the host and record one `functional_evidence` result per flow \
             with the Workflow's protocol script"
        ));
    }

    #[test]
    fn test_the_stop_text_names_the_remedy_for_a_flow_with_no_block_and_for_a_malformed_setup() {
        let stop = |reason: &str| {
            let flow =
                json!({"flow_id": "flow-1", "rerun": false, "passed": false, "reason": reason});
            let report = json!({"flows": [flow]});
            text(fr::GATE_FLOWS_NOT_RUNNABLE, "d", Some(report))
        };
        let no_block = stop(fr::NO_BLOCK_REASON);
        for needle in [
            fr::NO_BLOCK_REASON,
            "give it a `host-rerun` block",
            "opened exactly as ```host-rerun",
            "inside another fence",
        ] {
            assert!(no_block.contains(needle), "{needle}");
        }
        let bad_setup = stop(fr::NO_SETUP_REASON);
        assert!(bad_setup.contains(fr::NO_SETUP_REASON));
        assert!(bad_setup.contains("one ```host-setup block"));
        assert!(!bad_setup.contains("give it a `host-rerun` block"));
        assert!(!stop("no command").contains("host-rerun` block, opened"));
        assert_eq!(fr::no_block_remedy(None), "");
    }

    #[test]
    fn a_stop_without_a_name_is_an_error() {
        let error = fr::gate_text("none", &fr::StopFacts::default()).unwrap_err();
        assert_eq!(error.to_string(), "no stop is named 'none'");
    }
}
