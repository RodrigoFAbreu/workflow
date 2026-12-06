//! The parity shim's ops for step 5g, part 3 (`git.<function>`): one op per function of
//! [`crate::git_transitions_5g3`], taking the JSON arguments of the Python wrappers `g5g3_*` in
//! `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! Every op runs the case's `setup` steps (those of 5b), then answers the 5f frame (`{"result"}`
//! or `{"raised"}` plus the exception's `evidence` and `errors`; with `PARITY_KEY_ORDER` the
//! result is its `json.dumps(indent=2)` text). Temp names come from a `FixedRootTemp`. The
//! acceptance act takes 5f's canned `run` and `resolve` (both required, so no case reaches a
//! real `gh`) and adds the recorded `runs`; the obligation seams of `complete_work_item` are 5g's
//! (the first `python3` of `PATH`, warnings on stderr). The ingest's content ids are canned by
//! `seam` (`plan_id`, `impl_id`, as slice 3c-3's ops) when the case gives one, else computed;
//! its baseline names draw `uuid4().hex` from a `SequenceIds`, and its warning goes to stderr.
//! The two command ops answer `{"code", "stdout"}` with the clock fixed at `G5G3_CLOCK`.

use std::cell::RefCell;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::clock::FixedClock;
use crate::forge::{Forge, GhLocation, SystemEnviron};
use crate::gate_policy::GatePolicy;
use crate::gate_policy_history::{Gp, GpCache};
use crate::git::SystemGit;
use crate::git_transitions as t;
use crate::git_transitions_5b_ops::{run_setup, KW};
use crate::git_transitions_5f_ops::{g5f_frame, Canned};
use crate::git_transitions_5f_policy::{NativeReviewGateStatus, PrForge};
use crate::git_transitions_5g::ObligationSeams;
use crate::git_transitions_5g3 as g;
use crate::ids::SequenceIds;
use crate::linecache::StderrWarnings;
use crate::parity_ops::{bad, Args, BadRequest, Frame};
use crate::pure_state::review_bundles::{ReviewContentSource, ReviewIo, WorktreeContent};
use crate::pure_state_ops4::CannedContent;
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

/// The wrappers' `G5G3_CLOCK`.
const G5G3_CLOCK: &str = "2026-03-04T05:06:07Z";

/// `{"code", "stdout"}` of a command (its stderr is empty unless it lets an exception escape,
/// which only the module's `__main__` does).
fn cli_value(o: g::CliOutcome) -> Value {
    json!({"code": o.status, "stdout": o.stdout})
}

/// Runs one op of this part. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    if !matches!(
        name,
        "acceptance_gate_report"
            | "apply_acceptance_satisfaction"
            | "satisfy_acceptance_gate"
            | "ingest_manual_review_verdict"
            | "ingest_two_stage_manual_verdict"
            | "acceptance_gate_cli"
            | "satisfy_acceptance_cli"
    ) {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    }
    let git = SystemGit::default();
    let python = SystemGit::with_program(t::system_python_program());
    let warn = StderrWarnings::for_process();
    let a = Args { op, args, kwargs };
    let cache = GpCache::new();
    let cx = Gp::new(&git, &cache);
    let tmp = FixedRootTemp::new(".");
    let obligations = ObligationSeams {
        git: &git,
        python: &python,
        temp: &tmp,
        warn: &warn,
    };
    // The forge of the acceptance act: the canned `run` and `resolve` (both required).
    let canned_forge = || -> Result<(Canned, GhLocation), BadRequest> {
        let spec = match a.opt(KW, "run") {
            Some(Value::Object(m)) => m.clone(),
            _ => return bad("a g5g3 forge case cans both run and resolve"),
        };
        let location = match a.opt(KW, "resolve") {
            Some(Value::Object(m)) => GhLocation {
                path: m
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                sha256: m
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            },
            _ => return bad("a g5g3 forge case cans both run and resolve"),
        };
        Ok((
            Canned {
                spec,
                seen: RefCell::new(Vec::new()),
            },
            location,
        ))
    };
    let environ = SystemEnviron;
    let forge = Forge {
        git: &git,
        temp: &tmp,
        environ: &environ,
    };
    let frame = |root: &str, r: Result<Value, Error>| g5f_frame(&git, root, r, false, None);
    let fr = match name {
        "acceptance_gate_report" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let status = NativeReviewGateStatus {
                git: &git,
                temp: &tmp,
            };
            let out = g::acceptance_gate_report(
                cx,
                &status,
                Path::new(r),
                a.raw(1, "state")?,
                a.string(2, "work_item_id")?,
            );
            frame(r, out)
        }
        "apply_acceptance_satisfaction" => {
            // No query: a `run` that is never called.
            let canned = Canned {
                spec: Map::new(),
                seen: RefCell::new(Vec::new()),
            };
            let s = g::AcceptanceSeams {
                cx,
                temp: &tmp,
                pr: PrForge {
                    forge: &forge,
                    run: &canned,
                    resolve: None,
                },
                obligations,
            };
            let r = match a.opt(3, "repo_root") {
                None => ".",
                Some(_) => a.string(3, "repo_root")?,
            };
            run_setup(&git, &a, r)?;
            let out = g::apply_acceptance_satisfaction(
                s,
                a.raw(0, "state")?,
                a.string(1, "work_item_id")?,
                a.string(2, "now")?,
                Path::new(r),
            );
            frame(r, out)
        }
        "satisfy_acceptance_gate" | "satisfy_acceptance_cli" => {
            let (canned, location) = canned_forge()?;
            let resolve = move |_: &Path| -> Result<GhLocation, Error> { Ok(location.clone()) };
            let s = g::AcceptanceSeams {
                cx,
                temp: &tmp,
                pr: PrForge {
                    forge: &forge,
                    run: &canned,
                    resolve: Some(&resolve),
                },
                obligations,
            };
            let (root, out) = match name {
                "satisfy_acceptance_gate" => {
                    let r = a.string(0, "repo_root")?;
                    run_setup(&git, &a, r)?;
                    let run_ref = a.opt(3, "run_ref").unwrap_or(&Value::Null);
                    let out = g::satisfy_acceptance_gate(
                        s,
                        Path::new(r),
                        a.string(1, "work_item_id")?,
                        a.string(2, "now")?,
                        run_ref,
                    );
                    (r, out)
                }
                _ => {
                    run_setup(&git, &a, ".")?;
                    let clock = FixedClock::from_stamp(G5G3_CLOCK).expect("a valid stamp");
                    let now = match a.opt(1, "now") {
                        None | Some(Value::Null) => None,
                        Some(_) => Some(a.string(1, "now")?),
                    };
                    let cwd = std::env::current_dir().map_err(|e| BadRequest(e.to_string()))?;
                    let out = g::satisfy_acceptance_cli(
                        s,
                        &clock,
                        &cwd,
                        a.string(0, "work_item_id")?,
                        now,
                    )
                    .map(cli_value);
                    (".", out)
                }
            };
            let mut extra = Map::new();
            extra.insert("runs".into(), Value::Array(canned.seen.borrow().clone()));
            g5f_frame(&git, root, out, false, Some(extra))
        }
        "acceptance_gate_cli" => {
            run_setup(&git, &a, ".")?;
            let cwd = std::env::current_dir().map_err(|e| BadRequest(e.to_string()))?;
            let out =
                g::acceptance_gate_cli(cx, &tmp, &cwd, a.string(0, "work_item_id")?).map(cli_value);
            frame(".", out)
        }
        _ => {
            // "ingest_manual_review_verdict" | "ingest_two_stage_manual_verdict"
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let canned = match a.opt(KW, "seam") {
                None | Some(Value::Null) => None,
                Some(seam) => Some(CannedContent::of(Some(seam)).map_err(BadRequest)?),
            };
            let native = WorktreeContent { git: &git };
            let content: &dyn ReviewContentSource = match &canned {
                Some(c) => c,
                None => &native,
            };
            let io = ReviewIo {
                content,
                temp: &tmp,
            };
            let ids = SequenceIds::new();
            let policy = GatePolicy::new(&git);
            let s = g::IngestSeams {
                git: &git,
                temp: &tmp,
                ids: &ids,
                io: &io,
                policy: &policy,
            };
            let req = g::IngestRequest {
                work_item_id: a.string(1, "work_item_id")?,
                stage: a.string(2, "stage")?,
                verdict_text: a.string(3, "verdict_text")?,
                now: a.string(4, "now")?,
                two_stage_only: a.opt(KW, "two_stage_only").and_then(Value::as_bool) == Some(true),
                run_ref: a.optional_string(KW, "run_ref")?,
            };
            let mut stderr = std::io::stderr();
            let out = if name == "ingest_manual_review_verdict" {
                g::ingest_manual_review_verdict(s, &mut stderr, Path::new(r), req)
            } else {
                let parsed =
                    crate::pure_state::manual_verdict::parse_manual_verdict(req.verdict_text);
                g::ingest_two_stage_manual_verdict(s, &mut stderr, Path::new(r), req, &parsed)
            };
            frame(r, out)
        }
    };
    Ok(Some(fr))
}
