"""Slice P9d's divergence pins. The one reader these histories reach at an operation where no
earlier slice's cases reach it is the gate-policy history's read of the committed state blobs
(`workflow_gate_policy._parse_gp`, through `effective_policy`'s adoption and floor history): at
`reconcile` (slice P6's and P9c's states hold no committed `gate_policy_` record), here after
`TestTriggerAndRemedyRuns`' floor commit (`trfloor`). At `next-action` slices P5c and P5f pinned
its float (`protocol-p5c-decide-policy-history-state-float-divergence`); its lone surrogate and
nesting are pinned here. Each pin edits the floor commit's state blob (one more key, `"x"`) and
keeps the working-tree state as it was (the floor commit's own, or the uncommitted state the step
already had), so only the history read sees the value: Python reads
what the Rust reader refuses, and Rust fails closed. `None` marks the agreeing neighbour (the
key is neither hashed nor returned: both sides read 128 levels)."""
import json

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
FLOAT, SURROGATE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"
#: (history step, op) at the floor commit: next-action after it, reconcile of row 14a's decision
SITES = [("trfloor", 1, "next"), ("trfloor", 2, "reconcile")]
VALUES = [("float", "1.5", FLOAT), ("lone-surrogate", '"\\ud800"', SURROGATE),
          ("nesting-1001-levels", "[" * 1000 + "]" * 1000, NESTING), ("nesting-128-levels", "[" * 127 + "]" * 127, None)]
#: the command-line forms (no path in either side's answer: no wrapper needed)
CLI = {("next", "float"), ("reconcile", "float")}


def with_key(text, literal):
    """The JSON object `text` with one more key, `"x"`, holding the JSON literal `literal`."""
    return json.dumps(json.loads(text), indent=2, ensure_ascii=False)[:-2] + ',\n  "x": ' + literal + "\n}\n"


def floor_commit(spec):
    """The index of the last commit whose state blob holds a `gate_policy_` record."""
    found = [n for n, commit in enumerate(spec["commits"])
             if '"gate_policy_floor"' in (commit["files"].get(STATE) or "")]
    assert found, "no floor commit"
    return found[-1]


def pin_cases(steps, g):
    """`g`: the gen_cases module (its case builders)."""
    by_site = {(s["history"], s["n"]): s for s in steps}
    out = []
    for history, n, name in SITES:
        step = by_site[(history, n)]
        assert step["op"][0] == name, (history, n, step["op"][0])
        for label, literal, defect in VALUES:
            repo = g.repo_of(step)
            at = floor_commit(repo)
            assert at == len(repo["commits"]) - 1, "the floor commit is HEAD"
            original = repo["commits"][at]["files"][STATE]
            repo["commits"][at]["files"][STATE] = with_key(original, literal)
            repo.setdefault("unstaged", {}).setdefault(STATE, original)  # the working tree as it was
            cid = "%spin-%s-history-state-%s%s" % (g.PREFIX, name, label, "-divergence" if defect else "")
            made = [g.function_case(cid, step, repo)]
            if (name, label) in CLI:
                made.append(g.cli_case(cid.replace("-pin-", "-pin-cli-"), step, repo))
            for case in made:
                if defect:
                    case["defect"] = defect
                out.append(case)
    return out
