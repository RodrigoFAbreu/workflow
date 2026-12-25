//! The pull request of a bound branch until it is ready: its identity, its discovery and creation,
//! its title and body, and the conditions of readiness.
//!
//! A pull request belongs to a binding only while its head, its base and its repository match. It
//! is made as a draft, marked ready only at the acceptance commit, and never recreated by itself
//! once somebody closed it.

use workflow_core::pyfmt::os::str_units;
use workflow_core::pyfmt::{
    decode_utf8_strict, is_space, py_lower, py_repr_code_points, py_repr_str,
};

use super::*;
use crate::conventional_commit;
use crate::forge::{same_text, Checks, PullRequest};
use crate::release_notes;
use crate::repo_policy::{MERGE_METHOD_SQUASH, TRIGGER_CONVENTIONAL_COMMIT};

/// The start of the one line that declares a plan's pull request title,
/// ``Pull request title: `<title>` ``.
pub const PLAN_TITLE_PREFIX: &str = "Pull request title:";
pub const SQUASH_BUTTON: &str = "Squash and merge";
pub const MERGE_BUTTON: &str = "Create a merge commit";

/// The marker line of every pull request body that the Controller writes.
pub fn pr_marker(work_item_id: &str) -> String {
    format!("<!-- workflow-controller: work_item={work_item_id} -->")
}

/// The `pr` field of a record.
pub fn pr_ref(pr: &PullRequest) -> Value {
    dict([
        ("number", number(&pr.number)),
        ("url", string(&pr.url)),
        ("is_draft", Value::Bool(pr.is_draft)),
        ("head_oid", string(&pr.head_oid)),
    ])
}

/// `(OWNER/NAME, number)` of `https://HOST/OWNER/NAME/pull/N`, with or without a last `/`.
fn pull_request_url(url: &str) -> Option<(String, &str)> {
    let url = url.strip_suffix('\n').unwrap_or(url);
    let url = url.strip_suffix('/').unwrap_or(url);
    let parts: Vec<&str> = url.strip_prefix("https://")?.split('/').collect();
    let [host, owner, name, "pull", number] = parts[..] else {
        return None;
    };
    let word = |part: &str| !part.is_empty() && !part.contains(is_space);
    let digits = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    ([host, owner, name].into_iter().all(word) && digits)
        .then(|| (format!("{owner}/{name}"), number))
}

/// Why `pr` is not the pull request of this binding: its head, its base and its repository.
pub fn identity_problems(record: &Value, pr: &PullRequest) -> Res<Vec<String>> {
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let expected = text(item(record, "repository")?, "forge_repository")?;
    let mut problems = Vec::new();
    if pr.head_ref != branch {
        problems.push(format!("its head is {}, not {branch}", pr.head_ref));
    }
    if pr.base_ref != trunk {
        problems.push(format!("its base is {}, not {trunk}", pr.base_ref));
    }
    if pr.is_cross_repository {
        problems.push("it comes from another repository (a fork)".to_owned());
    }
    let own = pull_request_url(&pr.url).is_some_and(|(repository, number)| {
        let number = number.trim_start_matches('0');
        let number = if number.is_empty() { "0" } else { number };
        py_lower(&repository) == py_lower(expected) && digits(&pr.number) == number
    });
    if !own {
        problems.push(format!(
            "its URL {} is not pull request #{} of {expected}",
            pr.url,
            digits(&pr.number)
        ));
    }
    Ok(problems)
}

/// Reads the pull request `pr` again, and refuses unless it is still this binding's.
pub fn verified_pr(ctx: &Context, record: &Value, pr: &PyInt) -> Res<PullRequest> {
    let found = ctx.forge_of(record)?.view_pr(pr)?;
    let problems = identity_problems(record, &found)?;
    if problems.is_empty() {
        return Ok(found);
    }
    let work_item_id = text(record, "work_item_id")?;
    let n = digits(pr);
    let message = format!(
        "pull request #{n} is no longer {work_item_id}'s: {}.",
        problems.join("; ")
    );
    let exit = format!(
        "restore pull request #{n}'s head and base on GitHub, or {} once it is closed",
        cli(work_item_id, NEW_PR, &ctx.repo_root)
    );
    Err(refuse_for(
        record,
        message,
        vec![exit],
        vec![("pr", number(pr))],
    ))
}

/// `int(record["pr"]["number"])`.
pub fn pr_number(record: &Value) -> Res<PyInt> {
    int(item(item(record, "pr")?, "number")?)
}

fn pr_event(pr: &PullRequest) -> Evidence<'static> {
    vec![("pr", number(&pr.number))]
}

fn in_state(record: &Value, state: &str, pr: &PullRequest) -> Value {
    with(record, [("state", string(state)), ("pr", pr_ref(pr))])
}

/// Reads the pull request of a `PR_CLOSED_UNMERGED` record again: open again, it is `PR_OPEN`;
/// merged, it is handled as merged; still closed, the record stays.
pub fn reopen_reread(ctx: &Context, key: &str, record: &Value) -> Res<Value> {
    let pr = verified_pr(ctx, record, &pr_number(record)?)?;
    match pr.state.as_str() {
        "OPEN" => {
            let open = in_state(record, PR_OPEN, &pr);
            write(ctx, key, &open, "reopened", pr_event(&pr))
        }
        "MERGED" => merged_handling(ctx, key, record, Some(&pr), &pr.head_oid),
        _ => Ok(record.clone()),
    }
}

/// The pull request of a `PR_OPEN` or `READY` record is no longer open.
pub fn pr_left_open(ctx: &Context, key: &str, record: &Value, pr: &PullRequest) -> Res<Value> {
    if pr.state == "MERGED" {
        return merged_handling(ctx, key, record, Some(pr), &pr.head_oid);
    }
    let closed = in_state(record, PR_CLOSED_UNMERGED, pr);
    write(ctx, key, &closed, "pr_closed_unmerged", pr_event(pr))
}

// ---------------------------------------------------------------------------
// Discovery and creation.
// ---------------------------------------------------------------------------

/// What the search for the pull requests of a branch found: the first of these that fits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Row {
    ExcludedOpen,
    ManyOpen,
    ManyMerged,
    Merged,
    Open,
    ClosedUnmerged,
    None,
}

impl Row {
    pub fn name(self) -> &'static str {
        match self {
            Row::ExcludedOpen => "excluded_open",
            Row::ManyOpen => "many_open",
            Row::ManyMerged => "many_merged",
            Row::Merged => "merged",
            Row::Open => "open",
            Row::ClosedUnmerged => "closed_unmerged",
            Row::None => "none",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Discovery {
    pub row: Row,
    /// The pull requests that the row names.
    pub prs: Vec<PullRequest>,
    /// The other closed pull requests, by number.
    pub closed: Vec<PyInt>,
    /// Why a number is excluded; only for [`Row::ExcludedOpen`].
    pub excluded: Vec<(PyInt, String)>,
}

/// The pull requests that this binding must never adopt, each with the reason: those it superseded
/// and those of the retired bindings of the same work item.
pub fn excluded_prs(runtime_root: &Path, key: &str, record: &Value) -> Res<Vec<(PyInt, String)>> {
    let mut excluded: Vec<(PyInt, String)> = Vec::new();
    let mut add = |value: &Value, why: &str| {
        let n = int(value)?;
        if !excluded.iter().any(|(known, _)| *known == n) {
            excluded.push((n, why.to_owned()));
        }
        Ok::<_, BranchError>(())
    };
    for n in list(record, "superseded_prs") {
        add(n, "superseded (milestone-binding --new-pr)")?;
    }
    let work_item_id = text(record, "work_item_id")?;
    for (_, old) in abandoned_records(runtime_root, key, work_item_id)? {
        let old = old.unwrap_or(Value::None);
        let own = nested(&old, "pr", "number").into_iter();
        for n in own.chain(list(&old, "superseded_prs")) {
            if !matches!(n, Value::None) {
                add(n, "of an abandoned binding")?;
            }
        }
    }
    Ok(excluded)
}

/// Lists the pull requests of the bound branch, keeps those of this binding, and finds the row.
pub fn discover(ctx: &Context, key: &str, record: &Value) -> Res<Discovery> {
    let mut matches = Vec::new();
    for pr in ctx.forge_of(record)?.list_prs(text(record, "branch")?)? {
        if identity_problems(record, &pr)?.is_empty() {
            matches.push(pr);
        }
    }
    let excluded = excluded_prs(&ctx.runtime_root, key, record)?;
    let is_excluded = |pr: &PullRequest| excluded.iter().any(|(n, _)| *n == pr.number);
    let (out, mut live): (Vec<_>, Vec<_>) = matches.into_iter().partition(is_excluded);
    let excluded_open: Vec<_> = out.into_iter().filter(|pr| pr.state == "OPEN").collect();
    let found = |row, prs, closed| Discovery {
        row,
        prs,
        closed,
        excluded: Vec::new(),
    };
    if !excluded_open.is_empty() {
        return Ok(Discovery {
            excluded,
            ..found(Row::ExcludedOpen, excluded_open, Vec::new())
        });
    }
    live.sort_by(|a, b| compare(&a.number, &b.number));
    let of = |state: &str| -> Vec<PullRequest> {
        live.iter()
            .filter(|pr| pr.state == state)
            .cloned()
            .collect()
    };
    let (open, merged, mut closed) = (of("OPEN"), of("MERGED"), of("CLOSED"));
    let numbers = |prs: &[PullRequest]| prs.iter().map(|pr| pr.number.clone()).collect();
    Ok(if open.len() >= 2 {
        found(Row::ManyOpen, open, Vec::new())
    } else if merged.len() >= 2 {
        found(Row::ManyMerged, merged, Vec::new())
    } else if !merged.is_empty() {
        found(Row::Merged, merged, numbers(&closed))
    } else if !open.is_empty() {
        found(Row::Open, open, numbers(&closed))
    } else if let Some(last) = closed.pop() {
        found(Row::ClosedUnmerged, vec![last], numbers(&closed))
    } else {
        found(Row::None, Vec::new(), Vec::new())
    })
}

/// The refusal of the rows that no step can go on from.
pub fn discovery_refusal(record: &Value, found: &Discovery) -> Res<Option<BranchError>> {
    let branch = text(record, "branch")?;
    let hashed = |pr: &PullRequest| format!("#{}", digits(&pr.number));
    let named: Vec<String> = found.prs.iter().map(hashed).collect();
    let (count, named) = (named.len(), named.join(", "));
    let (message, exit) = match found.row {
        Row::ExcludedOpen => {
            let reasons = found.prs.iter().map(|pr| {
                let why = found.excluded.iter().find(|(n, _)| *n == pr.number);
                format!("{} ({})", hashed(pr), why.map_or("", |(_, why)| why))
            });
            let reasons: Vec<String> = reasons.collect();
            let message = format!(
                "pull request(s) {} for {branch} are open again. They are never adopted, and no \
                 new pull request can be created while one is open for the same head and base.",
                reasons.join(", ")
            );
            (message, format!("close {named} on GitHub"))
        }
        Row::ManyOpen => (
            format!("{count} open pull requests match {branch}: {named}."),
            "close the extras on GitHub".to_owned(),
        ),
        Row::ManyMerged => (
            format!(
                "{count} merged pull requests match {branch}: {named}. The records that excluded \
                 the older ones were lost with the runtime root, and the Controller cannot tell \
                 which is this binding's."
            ),
            "the lost-runtime-root recovery: restore <runtime_root>/repositories/<repo_key> from \
             a backup"
                .to_owned(),
        ),
        _ => return Ok(None),
    };
    let numbers = found.prs.iter().map(|pr| number(&pr.number)).collect();
    let extra = vec![("prs", Value::List(numbers))];
    Ok(Some(refuse_for(record, message, vec![exit], extra)))
}

/// `sorted({*superseded_prs, *closed})`.
pub fn superseded_with(record: &Value, closed: &[PyInt]) -> Res<Value> {
    let mut all = closed.to_vec();
    for n in list(record, "superseded_prs") {
        all.push(int(n)?);
    }
    all.sort_by(compare);
    all.dedup();
    Ok(Value::List(all.iter().map(number).collect()))
}

/// Finds or creates the pull request of a `PR_PLANNED` record, from the branch. Gives the next
/// record.
pub fn discover_on_branch(
    ctx: &Context,
    key: &str,
    record: &Value,
    head: &HeadState,
) -> Res<Value> {
    let work_item_id = text(record, "work_item_id")?;
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let found = discover(ctx, key, record)?;
    if let Some(refusal) = discovery_refusal(record, &found)? {
        return Err(refusal);
    }
    let superseded = ("superseded_prs", superseded_with(record, &found.closed)?);
    if let Some(pr) = found.prs.first() {
        let (state, name) = match found.row {
            Row::Merged => {
                let record = with(record, [superseded]);
                return merged_handling(ctx, key, &record, Some(pr), &pr.head_oid);
            }
            Row::Open => (PR_OPEN, "pr_adopted"),
            _ => (PR_CLOSED_UNMERGED, "pr_closed_unmerged"),
        };
        let next = with(&in_state(record, state, pr), [superseded]);
        return write(ctx, key, &next, name, pr_event(pr));
    }
    // There is none. Whether one is needed is decided again, over the same fetch.
    let tip = tip(head)?;
    let trunk_tip = text(item(record, "last_observation")?, "remote_trunk")?;
    if ancestor(ctx, tip, trunk_tip)? {
        if is_complete(&committed_state(ctx, tip)?, work_item_id) {
            return merged_handling(ctx, key, record, None, tip);
        }
        let bound = with(record, [("state", string(BRANCH_BOUND))]);
        let details = vec![("tip", string(tip))];
        return write(ctx, key, &bound, "pr_not_needed", details);
    }
    let record = ensure_pushed(ctx, key, record, tip)?;
    let (title, body) = if is_squash(&record)? {
        let declared = declared_title(ctx, work_item_id)?;
        let body = squash_body(
            work_item_id,
            declared.plan_path.as_deref(),
            &Body::default(),
        );
        (
            declared.title.unwrap_or_else(|| work_item_id.to_owned()),
            body,
        )
    } else {
        let items = work_items(&worktree_state(ctx)?, "the working tree's state")?;
        let plan = match items
            .get(work_item_id)
            .and_then(|item| item.get("plan_path"))
        {
            Some(Value::Str(path)) if !path.is_empty() => path,
            _ => "unrecorded",
        };
        let body = format!(
            "Milestone `{work_item_id}` (plan: `{plan}`), driven by workflow-controller. A human \
             merges it with \"{MERGE_BUTTON}\".\n\n{}\n",
            pr_marker(work_item_id)
        );
        (work_item_id.to_owned(), body)
    };
    let pr = ctx
        .forge_of(&record)?
        .create_draft_pr(branch, trunk, &title, &body)?;
    let mut problems = identity_problems(&record, &pr)?;
    if !problems.is_empty() || pr.state != "OPEN" {
        if problems.is_empty() {
            problems.push(format!("it is {}", pr.state));
        }
        let message = format!(
            "the pull request #{} just created for {branch} does not verify: {}.",
            digits(&pr.number),
            problems.join("; ")
        );
        return Err(refuse_for(&record, message, Vec::new(), pr_event(&pr)));
    }
    let created = with(&pr_ref(&pr), [("created", Value::Bool(true))]);
    let open = with(&record, [("state", string(PR_OPEN)), ("pr", created)]);
    write(ctx, key, &open, "pr_created", pr_event(&pr))
}

// ---------------------------------------------------------------------------
// The title and the body under the `squash` merge method.
// ---------------------------------------------------------------------------

/// Whether the binding's policy merges with "Squash and merge".
pub fn is_squash(record: &Value) -> Res<bool> {
    Ok(binding_policy(record)?.milestone_branches.merge_method == MERGE_METHOD_SQUASH)
}

/// The pull request title that a plan declares, read at `HEAD`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeclaredTitle {
    pub plan_path: Option<String>,
    pub title: Option<String>,
    /// Why there is no title.
    pub problem: Option<String>,
}

/// The title bytes in the one line of a plan that starts with [`PLAN_TITLE_PREFIX`], or why there
/// is none. The grammar of the title is the caller's to check.
pub fn plan_title(plan: &[u8]) -> Result<&[u8], String> {
    let lines: Vec<&[u8]> = plan
        .split(|b| *b == b'\n')
        .filter(|line| line.starts_with(PLAN_TITLE_PREFIX.as_bytes()))
        .collect();
    let [line] = lines[..] else {
        return Err(format!(
            "the plan has {} `{PLAN_TITLE_PREFIX}` lines, not exactly one",
            lines.len()
        ));
    };
    let title = line[PLAN_TITLE_PREFIX.len()..]
        .strip_prefix(b" `")
        .and_then(|rest| rest.strip_suffix(b"`"))
        .filter(|title| !title.is_empty() && !title.iter().any(|b| matches!(b, b'`' | b'\r')));
    title.ok_or_else(|| {
        format!(
            "the plan's line {} is not ``{PLAN_TITLE_PREFIX} `<title>` ``",
            py_repr_code_points(&str_units(line))
        )
    })
}

/// Why `title` is not a valid pull request title: by the change types of the policy committed at
/// `HEAD` when it releases by Conventional Commits, else by the grammar alone.
pub fn title_problem(ctx: &Context, title: &str) -> Res<Option<String>> {
    let policy = repo_policy::read_committed_policy(&ctx.repo_root, "HEAD")?;
    let checked = match policy {
        Some(policy) if policy.release.trigger == TRIGGER_CONVENTIONAL_COMMIT => {
            let change_types = policy.release.change_types.into_iter().collect();
            conventional_commit::bump(title, &change_types).map(drop)
        }
        _ => conventional_commit::parse(title).map(drop),
    };
    match checked {
        Ok(()) => Ok(None),
        Err(error) if error.kind.is_a(ErrorKind::InvalidTitleError) => Ok(Some(error.message)),
        Err(error) => Err(error.into()),
    }
}

/// The title that the plan of `work_item_id` declares, from the commit at `HEAD` only: an edit that
/// is not committed changes nothing.
pub fn declared_title(ctx: &Context, work_item_id: &str) -> Res<DeclaredTitle> {
    let items = work_items(
        &committed_state(ctx, "HEAD")?,
        &format!("{STATE_REL_PATH} at HEAD"),
    )?;
    let none = |plan_path: Option<&str>, problem: String| DeclaredTitle {
        plan_path: plan_path.map(str::to_owned),
        title: None,
        problem: Some(problem),
    };
    let path = match items
        .get(work_item_id)
        .and_then(|item| item.get("plan_path"))
    {
        Some(Value::Str(path)) if !path.is_empty() => path.as_str(),
        _ => {
            let problem =
                format!("{STATE_REL_PATH} at HEAD records no plan_path for {work_item_id}");
            return Ok(none(None, problem));
        }
    };
    let Some(plan) = gitrepo::show(&ctx.repo_root, "HEAD", path, ctx.git())? else {
        return Ok(none(Some(path), format!("HEAD has no {path}")));
    };
    let title = match plan_title(&plan) {
        Ok(title) => title,
        Err(problem) => return Ok(none(Some(path), problem)),
    };
    let Ok(title) = std::str::from_utf8(title) else {
        let title = py_repr_code_points(&str_units(title));
        let problem = format!("the plan's declared title {title} is not valid UTF-8");
        return Ok(none(Some(path), problem));
    };
    Ok(match title_problem(ctx, title)? {
        Some(problem) => none(Some(path), problem),
        None => DeclaredTitle {
            plan_path: Some(path.to_owned()),
            title: Some(title.to_owned()),
            problem: None,
        },
    })
}

/// What [`squash_body`] adds at readiness.
#[derive(Clone, Copy, Debug, Default)]
pub struct Body<'a> {
    /// The acceptance commit and the branch.
    pub accepted: Option<(&'a str, &'a str)>,
    pub notes_block: Option<&'a str>,
    /// The policy opted in to auto-merge, so nobody is told to merge.
    pub auto_merge: bool,
}

/// The pull request body under the `squash` merge method, which becomes the body of the squash
/// commit. No line of it is a Git trailer.
pub fn squash_body(work_item_id: &str, plan_path: Option<&str>, more: &Body) -> String {
    let plan = plan_path.filter(|path| !path.is_empty());
    let mut body = more
        .notes_block
        .map_or(String::new(), |block| format!("{block}\n\n"));
    body.push_str(&format!(
        "Milestone `{work_item_id}`, planned in `{}`, driven by workflow-controller.",
        plan.unwrap_or("unrecorded")
    ));
    if let Some((commit, branch)) = more.accepted {
        let how = if more.auto_merge {
            "squash-merged into the trunk as one commit".to_owned()
        } else {
            format!("merge with \"{SQUASH_BUTTON}\"")
        };
        body.push_str(&format!("\nAccepted at {commit} on `{branch}`; {how}."));
    }
    format!("{body}\n\n{}\n", pr_marker(work_item_id))
}

pub const NOTES_ABSENT: &str = "absent";
pub const NOTES_EMPTY: &str = "empty";
pub const NOTES_INCLUDED: &str = "included";

/// The release notes of the milestone at the acceptance commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MilestoneNotes {
    /// [`NOTES_ABSENT`], [`NOTES_EMPTY`] or [`NOTES_INCLUDED`].
    pub status: &'static str,
    pub path: String,
    /// The rendered block, or why the section cannot be carried; only for [`NOTES_INCLUDED`].
    pub block: Option<Result<String, String>>,
}

/// The notes at the path and heading of the binding's own policy, from the tree of the acceptance
/// commit `a`; `None` when that policy has no `release_notes`.
pub fn milestone_notes(ctx: &Context, record: &Value, a: &str) -> Res<Option<MilestoneNotes>> {
    let Some(config) = binding_policy(record)?.milestone_branches.release_notes else {
        return Ok(None);
    };
    let work_item_id = text(record, "work_item_id")?;
    let path = config.path_for(work_item_id)?;
    let raw = gitrepo::show(&ctx.repo_root, a, &path, ctx.git())?;
    let (status, block) = match raw.as_deref().map(decode_utf8_strict) {
        None => (NOTES_ABSENT, None),
        Some(Err(error)) => {
            let problem = format!("{path} at {a} is not valid UTF-8 ({error})");
            (NOTES_INCLUDED, Some(Err(problem)))
        }
        Some(Ok(text)) => match release_notes::extract_section(&text, &config.heading) {
            None => (NOTES_ABSENT, None),
            Some(notes) if notes.is_empty() => (NOTES_EMPTY, None),
            Some(notes) => {
                let block = match release_notes::notes_problem(&notes) {
                    None => Ok(release_notes::render_block(work_item_id, &notes)),
                    Some(problem) => Err(format!(
                        "the `## {}` section of {path}, {}",
                        config.heading,
                        problem.describe()
                    )),
                };
                (NOTES_INCLUDED, Some(block))
            }
        },
    };
    Ok(Some(MilestoneNotes {
        status,
        path,
        block,
    }))
}

/// Edits the pull request, which the forge reads again. After a stop the next step finds nothing
/// left to edit.
fn edit_pr(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PyInt,
    title: Option<&str>,
    body: Option<&str>,
    notes_status: Option<&str>,
) -> Res<()> {
    ctx.forge_of(record)?.edit_pr(pr, title, body)?;
    let mut details = vec![
        ("pr", number(pr)),
        ("title", optional(title)),
        ("body", Value::Bool(body.is_some())),
    ];
    details.extend(notes_status.map(|status| ("release_notes", string(status))));
    event(ctx, key, record, "pr_edited", details)
}

/// Sets the declared title on an open pull request that has another one. Without a valid
/// declaration nothing is edited.
pub fn sync_title(ctx: &Context, key: &str, record: &Value, pr: &PullRequest) -> Res<()> {
    let declared = declared_title(ctx, text(record, "work_item_id")?)?;
    match declared.title {
        Some(title) if title != pr.title => {
            edit_pr(ctx, key, record, &pr.number, Some(&title), None, None)
        }
        _ => Ok(()),
    }
}

/// Readiness under the `squash` merge method, before the checks: the title (a declared one wins,
/// else a valid current one stays), then the body with the acceptance commit and the release notes,
/// checked as a whole before anything is edited. An edit ends the step, so `READY` is never written
/// on checks that ran before it. Also gives the status of the notes.
pub fn sync_for_readiness(
    ctx: &Context,
    key: &str,
    record: &Value,
    pr: &PullRequest,
    a: &str,
) -> Res<(Option<Gate>, Option<&'static str>)> {
    let work_item_id = text(record, "work_item_id")?;
    let branch = text(record, "branch")?;
    let n = digits(&pr.number);
    let stop = |code, message: String, exit: String| {
        Ok::<_, BranchError>(Some(Gate {
            merge_method: MERGE_METHOD_SQUASH,
            ..gate(code, record, message, vec![exit])?
        }))
    };
    let declared = declared_title(ctx, work_item_id)?;
    if declared.title.is_none() {
        if let Some(problem) = title_problem(ctx, &pr.title)? {
            let message = format!(
                "pull request #{n}'s title {} is not a valid Conventional Commit ({problem}), and \
                 the plan declares none ({}). A squash merge makes the title the trunk commit's \
                 subject. The plan can no longer be amended after acceptance, so set a valid title \
                 on GitHub",
                py_repr_str(&pr.title),
                or_none(declared.problem.as_deref())
            );
            let exit =
                format!("set a valid Conventional Commit title on pull request #{n} on GitHub");
            return Ok((stop(GATE_PR_TITLE_INVALID, message, exit)?, None));
        }
    }
    let title = declared.title.as_deref().filter(|title| *title != pr.title);
    let notes = milestone_notes(ctx, record, a)?;
    let status = notes.as_ref().map(|notes| notes.status);
    let block = notes.as_ref().and_then(|notes| notes.block.as_ref());
    let more = Body {
        accepted: Some((a, branch)),
        notes_block: block.and_then(|block| block.as_deref().ok()),
        auto_merge: release_wait_applies(record)?,
    };
    let body = squash_body(work_item_id, declared.plan_path.as_deref(), &more);
    let problem = match (&notes, block) {
        (_, Some(Err(problem))) => Some(problem.clone()),
        (Some(notes), Some(Ok(_))) => release_notes::paragraph_problem(&body, None)?.map(|found| {
            format!(
                "the body carrying the notes of {}, {}",
                notes.path,
                found.describe()
            )
        }),
        _ => None,
    };
    if let Some(problem) = problem {
        let message = format!(
            "the release notes of {work_item_id} cannot go into pull request #{n}'s body: \
             {problem}. The pull request is not edited. A commit after the acceptance commit {a} \
             stops readiness (post_acceptance_commits), so the notes are supplied at release \
             instead"
        );
        let exit = format!(
            "merge pull request #{n} on GitHub with \"{SQUASH_BUTTON}\", then supply the notes in \
             a later trunk commit whose message carries the block `python3 tools/release.py \
             notes-block --work-item {work_item_id} <file>` prints"
        );
        return Ok((stop(GATE_RELEASE_NOTES_INVALID, message, exit)?, status));
    }
    let body = (!same_text(&pr.body, &body)).then_some(body.as_str());
    if title.is_none() && body.is_none() {
        return Ok((None, status));
    }
    edit_pr(ctx, key, record, &pr.number, title, body, status)?;
    let message = format!("pull request #{n}'s title or body was just updated; its checks re-run");
    let exit = "re-run the step once the checks finish".to_owned();
    Ok((stop(GATE_CHECKS_PENDING, message, exit)?, status))
}

// ---------------------------------------------------------------------------
// Readiness.
// ---------------------------------------------------------------------------

/// Readiness of a `PR_OPEN` record whose work item is complete in the branch's committed state:
/// every condition in order, then the pull request is marked ready, read again, `READY` is written
/// with the accepted head, and the merge step runs. A condition that fails is a gate.
pub fn readiness(ctx: &Context, key: &str, record: &Value, head: &HeadState) -> Res<Step> {
    let work_item_id = text(record, "work_item_id")?;
    let (branch, trunk) = (text(record, "branch")?, text(record, "trunk")?);
    let remote = text(item(record, "repository")?, "remote")?;
    let pr_number = pr_number(record)?;
    let n = digits(&pr_number);
    let changes = gitrepo::tracked_changes(&ctx.repo_root, ctx.git(), false)?;
    if !changes.is_empty() {
        let message = format!(
            "{work_item_id} is accepted, but the tracked tree has changes: {}",
            changes.join(", ")
        );
        let exits = vec!["commit, stash or discard them".to_owned()];
        return gate(GATE_DIRTY_TREE, record, message, exits).map(Step::Gate);
    }
    // The tip is exactly the acceptance commit.
    let tip = tip(head)?;
    let start = text(record, "branch_point")?;
    let search = find_acceptance_commit(ctx, work_item_id, start, tip)?;
    let Some(a) = search.commit else {
        let found = match &search.untrailered {
            Some(commit) => format!(
                "{commit} records it {MILESTONE_COMPLETE} without the `{TRAILER_WORK_ITEM}: \
                 {work_item_id}` trailer, so the phase changed outside /accept-milestone"
            ),
            None => format!("no commit on {start}..{tip} records the change"),
        };
        return Err(refuse_for(
            record,
            format!("{work_item_id} has no acceptance commit: {found}."),
            vec!["accept the milestone with /accept-milestone".to_owned()],
            vec![("untrailered", optional(search.untrailered.as_deref()))],
        ));
    };
    let squash = is_squash(record)?;
    let (button, merge_method) = if squash {
        (SQUASH_BUTTON, MERGE_METHOD_SQUASH)
    } else {
        (MERGE_BUTTON, MERGE_METHOD_MERGE)
    };
    let for_a_person = |code, message, exit| {
        Ok(Step::Gate(Gate {
            merge_method,
            ..gate(code, record, message, vec![exit])?
        }))
    };
    if tip != a {
        let after = gitrepo::first_parent_log(&ctx.repo_root, &a, tip, ctx.git())?;
        let message = format!(
            "{branch} has commits after the acceptance commit {a}: {}. A pull request is marked \
             ready only at the accepted head, and the Controller never removes commits. A human \
             decides: merge anyway on GitHub (mark it ready, \"{button}\"), after which the \
             merged-PR handling converges; otherwise this gate persists",
            after.join(", ")
        );
        let exit = format!("merge pull request #{n} on GitHub anyway with \"{button}\"");
        return for_a_person(GATE_POST_ACCEPTANCE_COMMITS, message, exit);
    }
    // It is pushed, and the pull request shows it.
    let observation = item(record, "last_observation")?;
    let mut pr = verified_pr(ctx, record, &pr_number)?;
    let remote_branch = observation.get("remote_branch");
    if remote_branch != Some(&string(&a)) || pr.state != "OPEN" || pr.head_oid != a {
        let message = format!(
            "pull request #{n} does not show the acceptance commit {a} yet ({remote}/{branch} is \
             {}; the pull request is {} at {})",
            shown(remote_branch)?,
            pr.state,
            pr.head_oid
        );
        let exits = vec!["re-run the step once GitHub shows the pushed head".to_owned()];
        let gate = gate(GATE_PR_HEAD_NOT_ACCEPTED, record, message, exits)?;
        return readiness_wait(ctx, record, gate).map(Step::Gate);
    }
    // The trunk did not move on.
    if !ancestor(ctx, text(observation, "remote_trunk")?, &a)? {
        let message = format!(
            "{remote}/{trunk} has moved {} commit(s) past {branch}'s base. Workflow 2.5.1 and \
             2.6.0 have no transition that moves a work item's base, so the Controller does not \
             integrate. The manual procedure: on GitHub, mark pull request #{n} ready and merge it \
             with \"{button}\"",
            shown(Some(item(observation, "behind")?))?
        );
        let exit = format!("mark pull request #{n} ready and merge it on GitHub with \"{button}\"");
        return for_a_person(GATE_INTEGRATION_REQUIRED, message, exit);
    }
    // Before the checks: one of them can be about the title, which only this edit corrects.
    let mut notes_status = None;
    if squash {
        let (gate, status) = sync_for_readiness(ctx, key, record, &pr, &a)?;
        if let Some(gate) = gate {
            return readiness_wait(ctx, record, gate).map(Step::Gate);
        }
        notes_status = status;
    }
    if binding_policy(record)?
        .milestone_branches
        .ready_requires_green_checks
    {
        if let Some(gate) = checks_gate(ctx, record, &pr_number)? {
            return readiness_wait(ctx, record, gate).map(Step::Gate);
        }
    }
    let forge = ctx.forge_of(record)?;
    if pr.is_draft {
        // No intent is recorded for this one: it can be repeated, and after a stop the next step
        // sees that the pull request is no draft.
        forge.mark_ready(&pr_number)?;
        pr = verified_pr(ctx, record, &pr_number)?;
        if pr.is_draft || pr.state != "OPEN" {
            let still = if pr.is_draft { "a draft" } else { &pr.state };
            let message = format!("pull request #{n} is still {still} after `gh pr ready`");
            let extra = vec![("pr", number(&pr_number))];
            return Err(refuse_for(record, message, Vec::new(), extra));
        }
    }
    let ready = with(
        &in_state(record, READY, &pr),
        [("accepted_head", string(&a))],
    );
    let mut details = vec![("pr", number(&pr_number)), ("accepted_head", string(&a))];
    details.extend(notes_status.map(|status| ("release_notes", string(status))));
    let record = write(ctx, key, &ready, "ready", details)?;
    merge_step(ctx, key, &record, head, &pr)
}

/// Under auto-merge a run may wait for the checks and for the pushed head, because the next step
/// then merges.
fn readiness_wait(ctx: &Context, record: &Value, mut gate: Gate) -> Res<Gate> {
    let waits = [GATE_CHECKS_PENDING, GATE_PR_HEAD_NOT_ACCEPTED].contains(&gate.code);
    if waits && auto_merge_applies(record, ctx)? {
        gate.waitable = true;
    }
    Ok(gate)
}

/// The gate of the checks: there is at least one, and each passed or was skipped. A failed one
/// counts before a pending one, and that before a cancelled one.
pub fn checks_gate(ctx: &Context, record: &Value, pr: &PyInt) -> Res<Option<Gate>> {
    let checks = match ctx.forge_of(record)?.pr_checks(pr)? {
        Checks::Checks(checks) => checks,
        Checks::NoChecks => Vec::new(),
    };
    let named = |bucket: &str| -> Option<String> {
        let names = checks.iter().filter(|check| check.bucket == bucket);
        let names: Vec<&str> = names.map(|check| check.name.as_str()).collect();
        (!names.is_empty()).then(|| names.join(", "))
    };
    let (code, what, exit) = if let Some(names) = named("fail") {
        (
            GATE_CHECKS_FAILING,
            format!("failing checks: {names}"),
            "fix the failures on the branch, or re-run the checks on GitHub",
        )
    } else if let Some(names) = named("pending") {
        (
            GATE_CHECKS_PENDING,
            format!("pending checks: {names}"),
            "re-run the step once the checks finish",
        )
    } else if checks.is_empty() {
        (
            GATE_CHECKS_PENDING,
            "no checks reported yet".to_owned(),
            "re-run the step once the checks finish",
        )
    } else if let Some(names) = named("cancel") {
        (
            GATE_CHECKS_CANCELLED,
            format!("cancelled checks: {names}"),
            "re-run the cancelled checks on GitHub",
        )
    } else {
        return Ok(None);
    };
    let message = format!("pull request #{} has {what}", digits(pr));
    gate(code, record, message, vec![exit.to_owned()]).map(Some)
}
