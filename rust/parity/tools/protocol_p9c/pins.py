"""Slice P9c's divergence pins. The one JSON family these histories reach that no earlier slice's
cases had at the operation is the repository's `WORKFLOW_CONFIG.json` (`_seed_unrouted` writes it;
no P5/P6/P7/P9a/P9b state has one): `read_state_and_config` reads it at the start of `next-action`,
`reconcile` and `record-external-result`, and row 1's `load_config` reads it again. Slice P3
pinned the function (`protocol-p3-read-state-and-config-config-float-divergence`); here it is
pinned at each operation, on a history step: Python reads what the Rust reader refuses, and Rust
fails closed (the reader's refusal: `state_unreadable`). `None` marks the agreeing boundary
neighbour (the config is not hashed or written, so 128 levels are read by both)."""
import json



CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
FLOAT, SURROGATE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"
#: (history step, op label) at the first read of each operation
SITES = [("h22", 0, "next"), ("h22", 1, "reconcile"), ("h22", 12, "rer")]
VALUES = [("float", "1.5", FLOAT), ("lone-surrogate", '"\\ud800"', SURROGATE),
          ("nesting-1001-levels", "[" * 1000 + "]" * 1000, NESTING), ("nesting-128-levels", "[" * 127 + "]" * 127, None)]
CLI = {("next", "float"), ("reconcile", "float")}
ROOTED = ('root=$(pwd -P); out=$("$@"; code=$?; printf x; exit $code); code=$?; '
          'printf "%s" "${out%x}" | sed "s|$root|<ROOT>|g"; exit $code')


def with_key(text, literal):
    """The JSON object `text` with one more key, `"x"`, holding the JSON literal `literal`."""
    return json.dumps(json.loads(text), indent=2, ensure_ascii=False)[:-2] + ',\n  "x": ' + literal + "\n}\n"


def committed(spec, path):
    value = None
    for commit in spec["commits"]:
        value = commit["files"].get(path, value)
    return value


def pin_cases(steps, g):
    """`g`: the gen_cases module (its case builders)."""
    by_site = {(s["history"], s["n"]): s for s in steps}
    out = []
    for history, n, name in SITES:
        step = by_site[(history, n)]
        assert step["op"][0] == name, (history, n, step["op"][0])
        for label, literal, defect in VALUES:
            repo = g.repo_of(step)
            current = repo.get("unstaged", {}).get(CONFIG) or committed(repo, CONFIG)
            repo.setdefault("unstaged", {})[CONFIG] = with_key(current, literal)
            cid = "%spin-%s-config-%s%s" % (g.PREFIX, name, label, "-divergence" if defect else "")
            made = [g.function_case(cid, step, repo)]
            if (name, label) in CLI:
                cli = g.cli_case(cid.replace("-pin-", "-pin-cli-"), step, repo)
                # the Rust refusal names the absolute config path: the wrapper replaces the
                # repository root by `<ROOT>` on both sides (the `tmp-paths` normalizer would be
                # stale on the Python side, which names no path), exit status kept
                for side in ("python", "rust"):
                    cli["argv"][side] = ["sh", "-c", ROOTED, "sh", *cli["argv"][side]]
                made.append(cli)
            for case in made:
                if defect:
                    case["defect"] = defect
                out.append(case)
    return out
