//! The tests of the Controller's `tests/test_release_notes.py`, with the same names. The parity
//! cases `c7-notes-*` compare the exact texts and Git calls.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use workflow_controller::gitrepo::{environ, parse_trailers, GitRepoError};
use workflow_controller::release_notes::{
    digest, extract_section, notes_problem, paragraph_problem, parse_message, render_block,
    resolve, start_marker, NotesProblem, ParsedMessage, Refusal, END_MARKER, MARKER_LINE_PREFIX,
    MAX_BODY_CHARS, MISSING, UNREADABLE, UNVERIFIED,
};
use workflow_controller::value::{dumps, Value};
use workflow_core::temp::{SystemTempRoot, TempRoot};

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
const WID: &str = "demo-milestone";
const NOTES: &str = "The settings file arrives.\n\n- `settings show` prints it.\n\
    - Telemetry v0 records each job.";

/// GitHub's wrap of a squash commit's body: each line over 72 characters is broken at spaces, and
/// no lines are joined.
fn github_wrap(text: &str) -> String {
    let length = |text: &str| text.chars().count();
    let mut out = Vec::new();
    for line in text.split('\n') {
        if length(line) <= 72 {
            out.push(line.to_owned());
            continue;
        }
        let mut current = String::new();
        for word in line.split(' ') {
            if !current.is_empty() && length(&current) + 1 + length(word) > 72 {
                out.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
        out.push(current);
    }
    out.join("\n")
}

/// The squash-mode body at readiness: `milestone_branch.squash_body`, which is not ported yet.
fn readiness_body(notes: &str) -> String {
    let accepted = "a".repeat(40);
    format!(
        "{}\n\nMilestone `{WID}`, planned in `docs/plans/{WID}.md`, driven by \
         workflow-controller.\nAccepted at {accepted} on `milestone/{WID}`; merge with \"Squash \
         and merge\".\n\n<!-- workflow-controller: work_item={WID} -->\n",
        render_block(WID, notes)
    )
}

/// A squash commit's message as GitHub writes it.
fn squash_message(body: &str) -> Vec<u8> {
    let body = github_wrap(body);
    format!(
        "feat: the milestone (#7)\n\n{}\n\n---------\n\n\
         Co-authored-by: Someone <someone@example.invalid>\n",
        body.trim_end_matches('\n')
    )
    .into_bytes()
}

fn marked(work_item: &str, digest: &str, notes: &str) -> String {
    format!("{MARKER_LINE_PREFIX} work_item={work_item} sha256={digest} -->\n{notes}\n{END_MARKER}")
}

fn block(work_item: &str, notes: &str) -> String {
    marked(work_item, &digest(notes), notes)
}

fn parsed(text: &str) -> ParsedMessage {
    parse_message(text.as_bytes()).unwrap()
}

// --------------------------------------------------------------- SectionTest

#[test]
fn test_the_section_runs_to_the_next_level_two_heading_trimmed() {
    let text = "# Milestone\n\n## Goal\n\nx\n\n## Release notes\n\n\nFirst line.\n\n### Sub\n\
        - item\n  \n\n## Next\nno\n";
    let section = extract_section(text, "Release notes");
    assert_eq!(section.unwrap(), "First line.\n\n### Sub\n- item");
    let section = extract_section("## Release notes\nonly\n", "Release notes");
    assert_eq!(section.unwrap(), "only");
}

#[test]
fn test_absent_and_empty_sections() {
    let section = |text| extract_section(text, "Release notes");
    assert_eq!(section("## Release notes and more\nx\n"), None);
    assert_eq!(section("### Release notes\nx\n"), None);
    let empty = section("## Release notes\n\n   \n## Next\n");
    assert_eq!(empty.as_deref(), Some(""));
}

#[test]
fn test_the_block_binds_the_work_item_and_the_digest() {
    let rendered = render_block(WID, NOTES);
    let lines: Vec<&str> = rendered.split('\n').collect();
    let first = format!(
        "<!-- workflow-controller: release-notes work_item={WID} sha256={} -->",
        digest(NOTES)
    );
    assert_eq!(lines[0], first);
    assert_eq!(lines[1..lines.len() - 1].join("\n"), NOTES);
    let last = "<!-- workflow-controller: release-notes end -->";
    assert_eq!(lines[lines.len() - 1], last);
    assert_eq!(END_MARKER.len(), 47);
    assert_eq!(MARKER_LINE_PREFIX.len(), 39);
}

// --------------------------------------------------------------- LineRuleTest

#[track_caller]
fn breaks(notes: &str, part: &str, line: Option<usize>) {
    let problem = notes_problem(notes).unwrap();
    assert!(problem.rule.contains(part), "{}", problem.rule);
    assert_eq!(problem.line, line);
}

#[test]
fn test_72_bytes_pass_and_73_do_not() {
    assert_eq!(notes_problem(&"x".repeat(72)), None);
    breaks(&format!("ok\n{}", "x".repeat(73)), "73 bytes", Some(2));
}

#[test]
fn test_a_72_character_line_with_an_accent_is_over_72_bytes() {
    let line = format!("é{}", "x".repeat(71));
    assert_eq!(line.chars().count(), 72);
    breaks(&line, "73 bytes", Some(1));
}

#[test]
fn test_trailing_space_tab_carriage_return_and_marker_text() {
    breaks("a line \nnext", "ends in a space", Some(1));
    breaks("a\tb", "tab", Some(1));
    breaks("one\r\ntwo", "carriage return", Some(1));
    let marker = "see <!-- workflow-controller: x -->";
    breaks(marker, "marker text", Some(1));
}

#[test]
fn test_each_line_rule_names_its_own_remedy() {
    let long = "x".repeat(73);
    for (notes, remedy) in [
        ("a line \nnext", "remove the trailing space"),
        ("a\tb", "replace the tab with spaces"),
        (&long, "wrap the section at 72 columns or remove the text"),
    ] {
        assert_eq!(notes_problem(notes).unwrap().remedy, remedy);
    }
}

#[test]
fn test_notes_need_a_non_blank_line() {
    for notes in ["", "\n", "  \n \n"] {
        breaks(notes, "no non-blank line", None);
    }
    assert_eq!(notes_problem(NOTES), None);
}

// --------------------------------------------------------------- TrailerRuleTest

fn body_problem(notes: &str) -> Option<NotesProblem> {
    paragraph_problem(&readiness_body(notes), None).unwrap()
}

/// What a plain `git interpret-trailers --parse` prints.
fn plain_git(input: &str, cwd: &Path, env: &[(&str, &Path)]) -> String {
    let mut command = Command::new("git");
    command.args(["interpret-trailers", "--parse"]);
    for name in environ().keys() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let mut child = command
        .envs(env.iter().copied())
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn test_a_trailer_paragraph_in_the_middle_is_refused_though_the_whole_body_parses_clean() {
    let notes = "Intro.\n\nFixes: the thing\nBreaking-Change: none\n\nOutro.";
    let whole = plain_git(&readiness_body(notes), Path::new("."), &[]);
    assert_eq!(whole, "");
    let problem = body_problem(notes).unwrap();
    assert_eq!(problem.excerpt, "Fixes: the thing");
    let remedy = "reword the paragraph or join it";
    assert!(problem.remedy.contains(remedy));
}

#[test]
fn test_a_bare_url_and_a_one_line_note_are_refused() {
    // A one-line note is a trailer to every Git; a bare URL is one only before Git 2.56.
    let note = "Note: this release changes the default.";
    for paragraph in ["https://example.com/x", note] {
        let is_trailer = !parse_trailers(paragraph).unwrap().trim().is_empty();
        assert!(is_trailer || paragraph != note);
        let problem = body_problem(&format!("Intro.\n\n{paragraph}\n\nOutro."));
        assert_eq!(problem.is_some(), is_trailer, "{paragraph}");
    }
}

#[test]
fn test_ordinary_shapes_pass() {
    for notes in [
        "A colon: inside prose is fine, as Git decides.",
        "- a list\nFixes: the thing",
        "Upgrade note: read the guide.",
        "**Breaking:** none",
        "| a | b |\n|---|---|\n| 1 | 2 |",
        NOTES,
    ] {
        assert_eq!(body_problem(notes), None, "{notes}");
    }
}

#[test]
fn test_the_markers_whole_or_reflowed_pass() {
    let body = github_wrap(&readiness_body(NOTES));
    assert_eq!(paragraph_problem(&body, None).unwrap(), None);
}

#[test]
fn test_the_length_limit() {
    let nothing = |_: &str| -> Result<String, GitRepoError> { Ok(String::new()) };
    let long = "x".repeat(MAX_BODY_CHARS + 1);
    let problem = paragraph_problem(&long, Some(&nothing)).unwrap().unwrap();
    assert!(problem.rule.contains("65536"));
    let problem = paragraph_problem(&long[1..], Some(&nothing)).unwrap();
    assert_eq!(problem, None);
}

/// A directory that is removed at the end of its test.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `trailer.separators = :=` makes `see=thing` a trailer for a plain Git, never for the check. The
/// check runs in a process of its own, since each setting is an environment or a directory.
#[test]
fn test_no_git_configuration_changes_the_parse() {
    let scratch = Scratch(SystemTempRoot.make_dir("release-notes-test-").unwrap());
    let root = scratch.0.as_path();
    let (home, repo) = (root.join("home"), root.join("repo"));
    fs::create_dir(&home).unwrap();
    let config = "[trailer]\n\tseparators = :=\n";
    fs::write(home.join(".gitconfig"), config).unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git").args(args).status().unwrap();
        assert!(status.success(), "{args:?}");
    };
    let repo_text = repo.to_str().unwrap();
    git(&["init", "-q", repo_text]);
    git(&["-C", repo_text, "config", "trailer.separators", ":="]);

    let body = Value::Str(readiness_body("see=thing"));
    let request = format!(
        r#"{{"op": "policy.calls", "args": [[["release_notes.paragraph_problem", "see=thing"], ["release_notes.paragraph_problem", {}]]]}}"#,
        dumps(&body).unwrap()
    );
    let request_file = root.join("request");
    fs::write(&request_file, request).unwrap();

    let (xdg, git_dir) = (home.join("xdg"), repo.join(".git"));
    let settings: [(&[(&str, &Path)], &Path); 4] = [
        (&[("HOME", &home), ("XDG_CONFIG_HOME", &xdg)], root),
        (&[], &repo),
        (
            &[
                ("GIT_CONFIG_COUNT", Path::new("1")),
                ("GIT_CONFIG_KEY_0", Path::new("trailer.separators")),
                ("GIT_CONFIG_VALUE_0", Path::new(":=")),
            ],
            root,
        ),
        (&[("GIT_DIR", &git_dir)], root),
    ];
    for (env, cwd) in settings {
        let plain = plain_git("\nsee=thing\n", cwd, env);
        assert_eq!(plain.trim(), "see: thing", "{env:?}");
        let done = Command::new(SHIM)
            .envs(env.iter().copied())
            .current_dir(cwd)
            .stdin(fs::File::open(&request_file).unwrap())
            .output()
            .unwrap();
        let answer = String::from_utf8(done.stdout).unwrap();
        assert_eq!(answer, "#json\n[{\"ok\":null},{\"ok\":null}]", "{env:?}");
    }
    assert_eq!(parse_trailers("see=thing").unwrap(), "");
}

// --------------------------------------------------------------- ParseMessageTest

#[track_caller]
fn round_trips(body: &str) {
    let parsed = parse_message(&squash_message(body)).unwrap();
    assert!(parsed.unattributable.is_empty());
    let [block] = &parsed.blocks[..] else {
        panic!("{parsed:?}")
    };
    assert_eq!(block.work_item_id, WID);
    assert_eq!(block.notes.as_deref(), Some(NOTES));
    assert_eq!(block.digest, Some(digest(NOTES)));
    assert_eq!(block.problem, None);
}

#[test]
fn test_the_round_trip_as_written_and_as_github_wraps_it() {
    let body = readiness_body(NOTES);
    round_trips(&body);
    let wrapped = github_wrap(&body);
    assert_ne!(wrapped, body);
    let split = |line: &str| line == "-->" || line.starts_with("sha256=");
    assert!(wrapped.split('\n').any(split));
    round_trips(&wrapped);
    let message = squash_message(&body);
    let resolution = resolve(&[("c1", &message)]).unwrap();
    assert_eq!(resolution.text, NOTES);
}

#[test]
fn test_the_wrap_shapes_of_0de0fd5_and_e8cd8f9() {
    let start = start_marker(WID, NOTES);
    let (head, digest) = start.rsplit_once(" sha256=").unwrap();
    for marker in [
        format!("{}\n-->", &start[..start.len() - 4]),
        format!("{head}\nsha256={digest}"),
        format!(
            "{MARKER_LINE_PREFIX}\n{}",
            &start[MARKER_LINE_PREFIX.len() + 1..]
        ),
    ] {
        round_trips(&format!(
            "{marker}\n{NOTES}\n{END_MARKER}\n\nMilestone x.\n<!-- workflow-controller:\n\
             work_item={WID} -->"
        ));
    }
}

#[test]
fn test_a_message_with_no_marker_line_contributes_nothing_in_any_encoding() {
    let quoted = format!(
        "docs: x\n\nThe marker `{}` is quoted.\n",
        start_marker(WID, NOTES)
    );
    for raw in [
        &b"docs: x\n\nplain \xff bytes\n"[..],
        quoted.as_bytes(),
        b"x\n\n <!-- workflow-controller: release-notes end -->\n",
    ] {
        assert_eq!(parse_message(raw).unwrap(), ParsedMessage::default());
    }
}

#[test]
fn test_a_marker_line_in_a_non_utf8_message_raises() {
    let mut raw = squash_message(&readiness_body(NOTES));
    raw.extend(b"\xff\n");
    assert!(parse_message(&raw).is_err());
}

#[test]
fn test_pairing_a_damaged_start_consumes_its_end() {
    let parsed = parsed(&format!("x\n\n{}\n", marked(WID, &"F".repeat(64), NOTES)));
    assert!(parsed.unattributable.is_empty());
    let [block] = &parsed.blocks[..] else {
        panic!("{parsed:?}")
    };
    assert!(block.damaged());
    assert!(block.problem.as_ref().unwrap().contains("sha256="));
}

#[test]
fn test_a_start_with_no_end_before_the_next_start_is_damaged_and_the_next_parses() {
    let parsed = parsed(&format!(
        "x\n\n{}\n{NOTES}\n{}\n",
        start_marker(WID, NOTES),
        block("other-item", "Other notes.")
    ));
    let found: Vec<_> = parsed
        .blocks
        .iter()
        .map(|block| (block.work_item_id.as_str(), block.damaged()))
        .collect();
    assert_eq!(found, [(WID, true), ("other-item", false)]);
    let notes = parsed.blocks[1].notes.as_deref();
    assert_eq!(notes, Some("Other notes."));
}

#[test]
fn test_unattributable_markers() {
    for text in [
        END_MARKER.to_owned(),
        block("a/b", NOTES),
        block("..", NOTES),
        format!(
            "{MARKER_LINE_PREFIX} sha256={} -->\n{NOTES}\n{END_MARKER}",
            "a".repeat(64)
        ),
        format!("{MARKER_LINE_PREFIX}-ish -->"),
    ] {
        let parsed = parsed(&format!("x\n\n{text}\n"));
        assert!(parsed.blocks.is_empty(), "{text}");
        assert_eq!(parsed.unattributable.len(), 1, "{text}");
    }
}

#[test]
fn test_empty_notes_and_two_blocks_for_one_item_are_damaged() {
    let problem = |text: String| {
        let parsed = parsed(&format!("x\n\n{text}\n"));
        assert_eq!(parsed.blocks.len(), 1);
        parsed.blocks[0].problem.clone().unwrap()
    };
    assert!(problem(block(WID, "")).contains("empty"));
    problem(block(WID, "  "));
    let two = format!("{}\n\n{}", block(WID, "One."), block(WID, "Two."));
    assert!(problem(two).contains("more than one block"));
}

#[test]
fn test_several_items_in_one_message_keep_message_order() {
    let text = format!(
        "x\n\n{}\n\n{}\n",
        block("b-item", "B."),
        block("a-item", "A.")
    );
    let parsed = parsed(&text);
    let ids: Vec<&str> = parsed
        .blocks
        .iter()
        .map(|block| block.work_item_id.as_str())
        .collect();
    assert_eq!(ids, ["b-item", "a-item"]);
}

// --------------------------------------------------------------- ResolveTest

fn message(blocks: &[&str]) -> Vec<u8> {
    format!("docs: notes\n\n{}\n", blocks.join("\n\n")).into_bytes()
}

fn refusal(messages: &[(&str, &[u8])]) -> Refusal {
    resolve(messages).unwrap_err()
}

#[test]
fn test_missing() {
    let refused = refusal(&[("c1", b"feat: x\n"), ("c2", b"docs: y\n\nbody\n")]);
    assert_eq!((refused.outcome, refused.supersedable), (MISSING, true));
    assert_eq!(refusal(&[]).outcome, MISSING);
}

#[test]
fn test_the_newest_block_supersedes_and_order_is_by_commit() {
    let resolution = resolve(&[
        ("c1", &message(&[&block("b-item", "Old B.")])),
        ("c2", &message(&[&block("a-item", "A.")])),
        (
            "c3",
            &message(&[&block("c-item", "C."), &block("b-item", "New B.")]),
        ),
    ])
    .unwrap();
    let used: Vec<_> = resolution
        .used
        .iter()
        .map(|used| (used.commit.as_str(), used.block.work_item_id.as_str()))
        .collect();
    assert_eq!(used, [("c2", "a-item"), ("c3", "c-item"), ("c3", "b-item")]);
    let superseded = ("c1".to_owned(), "b-item".to_owned());
    assert_eq!(resolution.superseded, [superseded]);
    assert_eq!(
        resolution.text,
        "### a-item\n\nA.\n\n### c-item\n\nC.\n\n### b-item\n\nNew B."
    );
    assert!(resolution.summary().contains("superseded b-item (c1)"));
}

#[test]
fn test_a_digest_mismatch_and_a_damaged_block_refuse_and_are_supersedable() {
    let good = message(&[&block(WID, NOTES)]);
    let edited = message(&[&block(WID, NOTES).replace("arrives", "arrived")]);
    let refused = refusal(&[("c1", &edited)]);
    assert_eq!((refused.outcome, refused.supersedable), (UNVERIFIED, true));
    assert_eq!(refused.work_items, [WID]);
    assert!(refused.problems[0].contains(&digest(NOTES)));
    let fixed = resolve(&[("c1", &edited), ("c2", &good)]).unwrap();
    assert_eq!(fixed.text, NOTES);
    let empty = message(&[&block(WID, "")]);
    assert_eq!(refusal(&[("c1", &empty)]).outcome, UNVERIFIED);
    let newer = message(&[&block(WID, "N.")]);
    let fixed = resolve(&[("c1", &empty), ("c2", &newer)]).unwrap();
    assert_eq!(fixed.text, "N.");
}

#[test]
fn test_unattributable_and_non_utf8_are_not_supersedable() {
    let good = message(&[&block(WID, NOTES)]);
    let orphan = refusal(&[("c1", &message(&[END_MARKER])), ("c2", &good)]);
    assert_eq!((orphan.outcome, orphan.supersedable), (UNVERIFIED, false));
    let mut bad = good.clone();
    bad.push(0xff);
    let refused = refusal(&[("c1", &bad), ("c2", &good)]);
    assert_eq!((refused.outcome, refused.supersedable), (UNREADABLE, false));
}
