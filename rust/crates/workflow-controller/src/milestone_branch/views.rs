//! Around the preflight: the probe that finds a repository without milestone branches, the check of
//! the branch after a worker, and what `inspect` and `status` show.
//!
//! The views read local Git and the records only. They write nothing and contact nobody.

use super::*;

/// What the probe read.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub key: String,
    /// The live records of the repository.
    pub records: Vec<(String, Value)>,
    /// Whether the tree of `HEAD` lists the policy file.
    pub policy_committed: bool,
}

impl Probe {
    /// There is no record and no policy: nothing else runs.
    pub fn inactive(&self) -> bool {
        self.records.is_empty() && !self.policy_committed
    }
}

/// Two reads of Git, or four when `HEAD` has no commit, and the records.
pub fn probe(ctx: &Context) -> Res<Probe> {
    let key = repo_key(&gitrepo::common_dir(&ctx.repo_root, ctx.git())?)?;
    let records = live_records(&ctx.runtime_root, &key)?;
    let policy_committed =
        gitrepo::head_tree_has(&ctx.repo_root, repo_policy::POLICY_PATH, ctx.git())?;
    Ok(Probe {
        key,
        records,
        policy_committed,
    })
}

/// The probe, and unless it found nothing the [`preflight`].
pub fn repository_preflight(ctx: &Context, requested: Option<&str>) -> Res<Outcome> {
    let found = probe(ctx)?;
    if found.inactive() {
        return Ok(Outcome::Proceed(Proceed::default()));
    }
    let policy = if found.policy_committed {
        HeadPolicy::Unread
    } else {
        HeadPolicy::Read(None)
    };
    let outcome = preflight(ctx, requested, policy)?;
    record_gate(ctx, &found.key, &outcome)?;
    Ok(outcome)
}

/// Stores the gate of `outcome` in the last observation of its record, with a streak that counts
/// each change of the code, so that a gate that comes back is told again. No event is written, and
/// nothing for a record that is not bound, terminal, in close-out or not observed yet.
fn record_gate(ctx: &Context, key: &str, outcome: &Outcome) -> Res<()> {
    let (id, code) = match outcome {
        Outcome::Gate(gate) => (gate.work_item_id.as_deref(), Some(gate.code)),
        Outcome::Proceed(found) => match found.binding.as_ref().map(|r| r.get("work_item_id")) {
            Some(Some(Value::Str(id))) => (Some(id.as_str()), None),
            _ => (None, None),
        },
    };
    let Some(id) = id else {
        return Ok(());
    };
    let Some(record) = read_record(&ctx.runtime_root, key, id)? else {
        return Ok(());
    };
    let state = text(&record, "state")?;
    if TERMINAL_STATES.contains(&state) || CLOSE_OUT_STATES.contains(&state) {
        return Ok(());
    }
    let Some(observation @ Value::Dict(_)) = record.get("last_observation") else {
        return Ok(());
    };
    let code = optional(code);
    let stored = observation.get("gate");
    let stored = stored.filter(|gate| matches!(gate, Value::Dict(_)));
    if stored.is_some_and(|gate| field(gate, "code") == code) {
        return Ok(());
    }
    let streak = match stored.and_then(|gate| gate.get("streak")) {
        None => PyInt::from_u64(0),
        Some(Value::Bool(streak)) => PyInt::from_u64(u64::from(*streak)),
        Some(streak @ Value::Int(_)) => int(streak)?,
        Some(other) => {
            let message = match other.type_name() {
                kind @ ("str" | "list") => {
                    format!("can only concatenate {kind} (not \"int\") to {kind}")
                }
                kind => format!("unsupported operand type(s) for +: '{kind}' and 'int'"),
            };
            return Err(raised("TypeError", message));
        }
    };
    let gate = dict([("code", code), ("streak", number(&streak.plus_one()))]);
    let observation = with(observation, [("gate", gate)]);
    rewrite(
        ctx,
        key,
        &with(&record, [("last_observation", observation)]),
    )?;
    Ok(())
}

/// After a worker ran under `binding`: `HEAD` is still on the bound branch, and its tip descends
/// from the one before the step. The branch is never repaired.
pub fn verify_post_step(ctx: &Context, binding: &Value, pre_step_tip: &str) -> Res<()> {
    let branch = text(binding, "branch")?;
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    let commit = head.commit.as_deref();
    let message = if head.branch.as_deref() != Some(branch) {
        format!(
            "the worker left HEAD on {}, not on the bound branch {branch}",
            head.branch.as_deref().unwrap_or("a detached commit")
        )
    } else {
        if let Some(commit) = commit {
            if ancestor(ctx, pre_step_tip, commit)? {
                return Ok(());
            }
        }
        format!(
            "the worker rewrote {branch}: its tip {} does not descend from the pre-step tip \
             {pre_step_tip}",
            or_none(commit)
        )
    };
    let evidence = vec![
        ("work_item_id", item(binding, "work_item_id")?.clone()),
        ("branch", string(branch)),
        ("pre_step_tip", string(pre_step_tip)),
        ("head_branch", optional(head.branch.as_deref())),
        ("head", optional(commit)),
    ];
    Err(
        ControllerError::new(ErrorKind::BranchInvariantViolatedError, message)
            .with_evidence(runtime::evidence(evidence))
            .into(),
    )
}

// ---------------------------------------------------------------------------
// What `inspect` and `status` show.
// ---------------------------------------------------------------------------

fn policy_view(policy: &RepositoryPolicy, source: &str) -> Value {
    let trunk = dict([
        ("branch", string(&policy.trunk_branch)),
        ("remote", string(&policy.trunk_remote)),
    ]);
    dict([
        ("path", string(repo_policy::POLICY_PATH)),
        ("source", string(source)),
        ("sha256", string(&policy.sha256)),
        (
            "milestone_branches_enabled",
            Value::Bool(policy.milestone_branches.enabled),
        ),
        ("release_enabled", Value::Bool(policy.release.enabled)),
        ("trunk", trunk),
        ("forge_repository", string(&policy.forge_repository)),
    ])
}

/// `value.get(key)`, `None` for an absent key.
fn field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::None)
}

/// A record's `merge` and `release`, `None` when absent.
fn merge_release_fields(record: &Value) -> [(&'static str, Value); 2] {
    [
        ("merge", field(record, "merge")),
        ("release", field(record, "release")),
    ]
}

fn binding_view(record: &Value) -> Res<Value> {
    let pr = match record.get("pr") {
        None | Some(Value::None) => Value::None,
        Some(pr) => dict([
            ("number", field(pr, "number")),
            ("url", field(pr, "url")),
            ("draft", field(pr, "is_draft")),
        ]),
    };
    let observation = match record.get("last_observation") {
        Some(seen) if truthy(Some(seen)) => {
            let keys = [
                "observed_at",
                "tip",
                "remote_branch",
                "remote_trunk",
                "fresh",
                "behind",
            ];
            dict(keys.map(|key| (key, field(seen, key))))
        }
        _ => Value::None,
    };
    let mut fields = Vec::new();
    for key in [
        "work_item_id",
        "state",
        "branch",
        "trunk",
        "branch_point",
        "binding_generation",
    ] {
        fields.push((key, item(record, key)?.clone()));
    }
    fields.extend([("pr", pr), ("last_observation", observation)]);
    fields.extend(merge_release_fields(record));
    Ok(with(&Value::Dict(Vec::new()), fields))
}

/// `, merge: ...` and `, release: ...` of a binding's line, for the fields that `view` has.
pub fn merge_release_text(view: &Value) -> Res<String> {
    let mut out = String::new();
    let present = |key| view.get(key).filter(|value| !matches!(value, Value::None));
    if let Some(merge) = present("merge") {
        out.push_str(&format!(
            ", merge: {} at {} (attempt {})",
            shown(merge.get("state"))?,
            shown(merge.get("head"))?,
            shown(merge.get("attempts"))?
        ));
    }
    if let Some(release) = present("release") {
        out.push_str(&format!(", release: {}", release_text(release)?));
    }
    Ok(out)
}

/// The record whose branch is at `HEAD`.
pub(super) fn governing<'v>(
    records: &'v [(String, Value)],
    head: &HeadState,
) -> Res<Option<&'v Value>> {
    let Some(branch) = &head.branch else {
        return Ok(None);
    };
    for (_, record) in records {
        if *item(record, "branch")? == string(branch) {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

/// The blocks that `inspect` adds: `repository_policy`, the snapshot of the governing binding or
/// else the policy at `HEAD`, and `milestone_branch`, the governing binding.
pub fn observation(ctx: &Context) -> Res<Value> {
    let found = probe(ctx)?;
    if found.inactive() {
        return Ok(Value::Dict(Vec::new()));
    }
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    if let Some(record) = governing(&found.records, &head)? {
        let policy = policy_view(&binding_policy(record)?, "binding");
        return Ok(dict([
            ("repository_policy", policy),
            ("milestone_branch", binding_view(record)?),
        ]));
    }
    let policy = if found.policy_committed {
        repo_policy::read_committed_policy(&ctx.repo_root, "HEAD")?
    } else {
        None
    };
    Ok(match policy {
        Some(policy) => dict([("repository_policy", policy_view(&policy, "HEAD"))]),
        None => Value::Dict(Vec::new()),
    })
}

/// One entry per live record below `runtime_root`, of every repository, for `status`.
pub fn binding_entries(runtime_root: &Path) -> Res<Vec<Value>> {
    let base = py_join(runtime_root, Path::new("repositories"));
    if !py_is_dir(&base) {
        return Ok(Vec::new());
    }
    let mut keys = Vec::new();
    for name in scandir_names(&base)? {
        if py_is_dir(&base.join(&name)) {
            keys.extend(name.into_string());
        }
    }
    keys.sort();
    let mut entries = Vec::new();
    for key in keys {
        for (id, record) in live_records(runtime_root, &key)? {
            let pr = record.get("pr").unwrap_or(&Value::None);
            let mut fields = vec![
                ("work_item_id", string(id)),
                ("state", item(&record, "state")?.clone()),
                ("branch", item(&record, "branch")?.clone()),
                ("pull_request", field(pr, "number")),
                (
                    "worktree_root",
                    field(item(&record, "repository")?, "worktree_root"),
                ),
            ];
            fields.extend(merge_release_fields(&record));
            entries.push(with(&Value::Dict(Vec::new()), fields));
        }
    }
    Ok(entries)
}

/// The `milestone:` lines of `status`.
pub fn binding_lines(runtime_root: &Path) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    for entry in binding_entries(runtime_root)? {
        let part = |key| shown(entry.get(key));
        let pr = match entry.get("pull_request") {
            None | Some(Value::None) => String::new(),
            pr => format!(", pull request #{}", shown(pr)?),
        };
        lines.push(format!(
            "milestone: {} {} on {}{pr} (worktree {}){}",
            part("work_item_id")?,
            part("state")?,
            part("branch")?,
            part("worktree_root")?,
            merge_release_text(&entry)?
        ));
    }
    Ok(lines)
}
