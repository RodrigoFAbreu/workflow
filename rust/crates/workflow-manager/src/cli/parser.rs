//! `build_parser`: the command line's options and help texts, word for word.

use workflow_core::pyargparse::{Arg, ArgumentParser};

use crate::advice::{self, PROGRAM};
use crate::release::INSTALL_PROFILES;

/// The module docstring of `cli.py`.
const DESCRIPTION: &str = concat!(
    "Command-line entry point.\n",
    "\n",
    "    workflow-manager status    <target> [--retention]\n",
    "    workflow-manager bootstrap <target> [--profile full|runtime] [--force]\n",
    "    workflow-manager update    <target> [--profile ...] [--force] [--dry-run]\n",
    "    workflow-manager doctor    <target> [--retention]\n",
    "    workflow-manager verify    <target>\n",
    "    workflow-manager adopt-retention-policy <target> [--confirm TEXT]\n",
    "    workflow-manager retention-cleanup <target> [--confirm TEXT]\n",
    "    workflow-manager uninstall <target>\n",
    "    workflow-manager releases\n",
    "    workflow-manager package build <release-dir> --out <dir>\n",
    "    workflow-manager package verify <archive> [--sha256 H]\n",
    "    workflow-manager --version\n",
    "\n",
    "Releases are published packages fetched through a verified cache\n",
    "(`--release-source`, `--release-cache`). The Manager's `published_releases.json`\n",
    "pins the releases it shipped with; a release published later is found by\n",
    "listing the source and verified by its own `SHA256SUMS` and manifest digest\n",
    "(`--pinned-only` turns that off). `--release-dir` installs an unpackaged\n",
    "release directory instead. `--release-version` picks the release.\n",
    "Without it, the two commands that *change* which release a repository is on\n",
    "-- `bootstrap` and `update` -- mean the newest published release, and the two\n",
    "that *report on* an installation -- `status` and `verify` -- mean the release\n",
    "the target says it has, so they never quietly grade a repository against\n",
    "something it was never installed from.\n",
    "\n",
    "`doctor` and `update --dry-run` read a repository and report what an update\n",
    "would do and which Workflow guarantees it would cross; they never write the\n",
    "repository (they write the release cache and one temporary snapshot, both\n",
    "outside it). `doctor` measures against the newest pinned release, or\n",
    "`--release-version`.\n"
);

const GLOBAL_OPTIONS_NOTE: &str = "Global options go before the command.";

fn exit_codes() -> String {
    let start = "Exit codes: 0 succeeded; 1 a problem was found, or no usable release; 2 the \
command line did not parse, or the command refused to run. The table per \
command is at ";
    format!("{start}{}.", advice::page("exit-codes.md", None))
}

/// A command's description, with the exit codes after it.
fn described(text: &str) -> String {
    format!("{text} {}", exit_codes())
}

pub(super) fn build_parser(
    version: impl Fn() -> String + Send + Sync + 'static,
    colorize: bool,
) -> ArgumentParser {
    let mut parser = ArgumentParser::new(PROGRAM)
        .description(DESCRIPTION)
        .epilog(format!("{GLOBAL_OPTIONS_NOTE} {}", exit_codes()))
        .raw_description();
    parser.add_argument(Arg::new(["--manager-root"]).path().help(
        "deprecated: a workflow-manager checkout holding \
distribution/workflow/<version>/",
    ));
    parser.add_argument(
        Arg::new(["--version"])
            .version(version)
            .help("print the Manager's own version and exit"),
    );
    parser.add_argument(Arg::new(["--release-version"]).help(
        "the Workflow release to use; goes before the command (default: bootstrap \
and update use the newest usable published release, status and verify the \
release the target records)",
    ));
    parser.add_argument(Arg::new(["--release-source"]).help(
        "where packages come from: a URL template with {version}, or a directory of \
<version>/ (default: $WORKFLOW_MANAGER_RELEASE_SOURCE, else the published \
releases); goes before the command",
    ));
    parser.add_argument(Arg::new(["--release-cache"]).help(
        "the release cache directory (default: $WORKFLOW_MANAGER_RELEASE_CACHE, else \
the user cache directory); goes before the command",
    ));
    parser.add_argument(Arg::new(["--pinned-only"]).store_true().help(
        "install only releases this Manager pins; never look for newer ones (also \
$WORKFLOW_MANAGER_PINNED_ONLY=1); goes before the command",
    ));
    parser.add_argument(Arg::new(["--release-dir"]).path().help(
        "install an unpackaged release directory instead of a package; goes before \
the command",
    ));
    parser.add_subparsers("command", true);
    parser.set_subparsers_metavar("COMMAND");

    let p = parser.add_parser("releases");
    p.set_summary("list published releases");
    p.set_description(described(
        "List the Workflow releases this Manager pins and whether each is in the \
release cache, then the published releases it has no pin for (unless \
--pinned-only). Reads the pin file, the cache and the source's listing; \
writes nothing. Exit 0 when it lists.",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);

    let p = parser.add_parser("package");
    p.set_summary("build or verify a Workflow release package");
    p.set_description(described(
        "`package build DIR --out OUT` writes a release directory's package, its \
manifest asset and SHA256SUMS to OUT. `package verify ARCHIVE [--sha256 H]` \
checks an archive against its manifest, and against H when given, in a \
temporary directory. Neither touches a repository. Exit 0 when it finishes, \
1 when the directory or archive is not a valid release.",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_subparsers("package_command", true);
    p.set_subparsers_metavar("ACTION");

    let q = p.add_parser("build");
    q.set_summary("build a package from a release directory");
    q.set_description(
        "Build the package, its manifest asset and SHA256SUMS from a release \
directory (the one holding manifest.json) into --out.",
    );
    q.add_argument(
        Arg::positional("release_dir")
            .path()
            .help("the release directory holding manifest.json"),
    );
    q.add_argument(
        Arg::new(["--out"])
            .path()
            .required(true)
            .help("where to write the three files"),
    );

    let q = p.add_parser("verify");
    q.set_summary("check a package archive");
    q.set_description(
        "Extract the archive into a temporary directory and check every file against \
its manifest.",
    );
    q.add_argument(
        Arg::positional("archive")
            .path()
            .help("the package archive to check"),
    );
    q.add_argument(Arg::new(["--sha256"]).help("also require the archive to have this digest"));

    let p = parser.add_parser("doctor");
    p.set_summary("report what an update would meet in a repository");
    p.set_description(described(
        "Read a repository and report what an update would do and which Workflow \
guarantees it would cross. Writes the release cache and a temporary \
snapshot outside the repository, never the repository. Exit 0: no blocked \
or warning finding (notes alone still exit 0); 1: a blocked or warning \
finding, an incomplete inspection included; 2: could not check. For a \
retention policy adopted with mode notify or both it also runs the \
retention report and prints a retention alert when a threshold is reached; \
that never changes the exit code. With --retention --json it prints only \
the alert as one JSON document and exits 0 whenever it is printed (2 for \
the refusals before it).",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository to inspect"),
    );
    p.add_argument(Arg::new(["--retention"]).store_true().help(
        "also report the repository's finished work items and their archives, by \
running the installed release's scripts/workflow_retention.py report \
(read-only; one forge query per finished item, so it can take a minute); \
not available when the repository's copy is changed or a link, or cannot be \
checked against the release; never changes an exit code",
    ));
    p.add_argument(Arg::new(["--json"]).store_true().help(
        "with --retention: print only the retention alert, as one JSON document \
(docs/retention.md); skips the compatibility report, refuses \
--release-version, --release-dir and --manager-root, and exits 0 whenever \
the document is printed",
    ));

    let p = parser.add_parser("status");
    p.set_summary("show a repository's installation and whether it is intact");
    p.set_description(described(
        "Print the release a managed repository records, its source, and whether its \
files match that release. Writes nothing in the repository. Exit 0: intact, \
or not managed; 1: problems found or no usable release; 2: the record is \
unreadable.",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the repository to look at"),
    );
    p.add_argument(Arg::new(["--retention"]).store_true().help(
        "also report the repository's finished work items and their archives, by \
running the installed release's scripts/workflow_retention.py report \
(read-only; one forge query per finished item, so it can take a minute); \
not available when the repository's copy is changed or a link, or cannot be \
checked against the release; never changes an exit code",
    ));

    let p = parser.add_parser("verify");
    p.set_summary("check that a repository matches its installed release");
    p.set_description(described(
        "Compare a managed repository's installed files with its release and list \
every difference. Writes nothing. Exit 0: matches; 1: problems found or no \
usable release; 2: the repository is not managed or its record is \
unreadable. For a retention policy adopted with mode notify or both it also \
runs the retention report and prints a retention alert when a threshold is \
reached; that never changes the exit code.",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository to check"),
    );

    let p = parser.add_parser("uninstall");
    p.set_summary("remove the files the Manager installed");
    p.set_description(described(
        "Remove the files the installation record lists and the record itself. \
Repository-local state (WORKFLOW_STATE.json, ACTIVE_MILESTONE.md and the \
like) is kept. Exit 0: removed; 2: the repository is not managed or its \
record is unreadable.",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository to uninstall"),
    );

    let p = parser.add_parser("adopt-retention-policy");
    p.set_summary("adopt the repository's retention policy file");
    p.set_description(described(
        "Read .workflow-manager/retention-policy.json and print its digest, mode, \
thresholds and the sentence that adopts it; writes nothing. With --confirm \
holding that sentence it writes .workflow-manager/retention-adoption.json, \
where a file with the unattended key is adopted only by 'Adopt the \
unattended retention policy DIGEST12.' and any other file only by 'Adopt \
the retention policy DIGEST12.'; which you then commit. The mode in force \
stays off unless the file is adopted unchanged. This release reads the \
policy and, for notify and both, evaluates its thresholds in verify and \
doctor; adopting archives, removes, prunes and sends nothing, and only \
retention-cleanup cleans up (for cleanup and both), with --confirm, or with \
--unattended when the file carries the unattended key and is adopted with \
the unattended sentence (which prunes too only when the file's \
unattended.prune is true). Only the repository's owner runs it with \
--confirm; an agent must not. Exit 0: previewed or adopted; 2: refused, \
nothing written (not managed, no valid file, the sentence does not match, \
.workflow-manager is a link, the record path is not a regular file).",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository whose policy to adopt"),
    );
    p.add_argument(Arg::new(["--confirm"]).metavar("TEXT").help(
        "adopt the file: text containing 'Adopt the retention policy DIGEST12.' (or, \
for a file with the unattended key, 'Adopt the unattended retention policy \
DIGEST12.') for the digest the preview prints",
    ));

    let p = parser.add_parser("retention-cleanup");
    p.set_summary("preview or run the cleanup an adopted retention policy allows");
    p.set_description(described(
        "For a retention policy adopted with mode cleanup or both, check that every \
precondition of a cleanup holds (both policy files are committed and \
unchanged, no tracked file is changed, the installed Workflow release is \
2.25.5 or later and its scripts/workflow_retention.py is the release's own, \
the retention report is complete and no removal is interrupted) and print \
which finished work items it would archive and then remove, oldest first, \
at most 5 per run, with the plan's digest and the sentence that confirms \
it. Without --confirm that is a preview: it writes nothing and runs the \
retention report once (one forge query per finished item, so gh must be \
signed in). With --confirm holding the sentence 'Run the retention cleanup \
DIGEST12.' for the plan's digest, it runs the plan: per item, in order, the \
Workflow's own `archive ID --apply`, then its verification (the dry run of \
`remove`), then `remove ID --apply`, each as the target's own \
scripts/workflow_retention.py. The first failure stops the run and the \
report says what was done and what was not. Nothing is committed (the \
review folders are untracked). Prune is never run by the confirmed run; \
with --unattended it runs only when the adopted policy's unattended.prune \
is true (see --unattended). Exit 0: the preview was printed, there is \
nothing to do, or every item was archived and removed (and, with \
--unattended, pruned); 1: the run stopped after its first per-item call \
(archive, the verification or remove) or a prune --apply was attempted, \
even if its script could not be started (the closing 'retention cleanup: \
stopped' line says where); 2: refused, or stopped before that first call \
(the policy changed or the run was interrupted while item 1's policy was \
read), nothing written (not managed, the policy is not adopted with that \
mode, a policy file is not committed, a tracked file is changed, the \
release is older than 2.25.5, the script is modified, the report is \
incomplete or unavailable, a removal was interrupted, the sentence does not \
name the current plan).",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository to clean up"),
    );
    p.add_argument(Arg::new(["--confirm"]).metavar("TEXT").help(
        "run the plan: text containing 'Run the retention cleanup DIGEST12.' for the \
plan digest the preview prints",
    ));
    p.add_argument(Arg::new(["--unattended"]).store_true().help(
        "run the plan under the adopted unattended policy, without --confirm: the \
adopted file must carry the unattended key (cleanup true) and be adopted \
with the unattended sentence; every safeguard of the confirmed run applies, \
the policy's keep_recent newest finished items stay, and one audit line per \
action or refusal is appended to \
$XDG_STATE_HOME/workflow-manager/retention-audit.jsonl (default \
~/.local/state). After the archive-and-remove phase, a policy with \
unattended.prune true also prunes: archives of finished items whose review \
folder is already gone, older than unattended.ttl_days, never one under an \
interrupted removal, at most unattended.prune_max_per_run per run, oldest \
first, only after the engine's own dry run lists exactly that set. Deleting \
an archive cannot be undone, and the archive store \
(~/.local/share/workflow-archive) is not backed up by the Manager",
    ));
    p.add_argument(Arg::new(["--json"]).store_true().help(
        "with --unattended, print the result as one JSON document on stdout \
(progress goes to stderr; a refusal prints nothing on stdout)",
    ));

    let p = parser.add_parser("bootstrap");
    p.set_summary("install the Workflow into a Git repository");
    p.set_description(described(
        "Install a Workflow release into a Git repository that is not yet managed: \
the release's files, blank state templates where none exist, the merged \
CLAUDE.md and .gitignore entries, and the installation record. Writes the \
repository. Exit 0: installed; 2: refused (not a repository, already \
managed, files in the way).",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the Git repository to install into"),
    );
    p.add_argument(
        Arg::new(["--profile"])
            .choices(INSTALL_PROFILES)
            .default("full")
            .help("which files to install (default: full)"),
    );
    p.add_argument(
        Arg::new(["--force"])
            .store_true()
            .help("overwrite files the repository already keeps at release paths"),
    );

    let p = parser.add_parser("update");
    p.set_summary("move a managed repository to another release");
    p.set_description(described(
        "Move a managed repository to the newest published release, or to \
--release-version (which goes before the command). Writes the repository \
unless --dry-run. Exit 0: updated; 2: refused (not managed, files edited \
locally, paths in use).",
    ));
    p.set_epilog(GLOBAL_OPTIONS_NOTE);
    p.add_argument(
        Arg::positional("target")
            .path()
            .help("the managed repository to update"),
    );
    p.add_argument(
        Arg::new(["--profile"])
            .choices(INSTALL_PROFILES)
            .help("which files to install (default: the one the record names)"),
    );
    p.add_argument(
        Arg::new(["--force"])
            .store_true()
            .help("overwrite managed files that were modified locally"),
    );
    p.add_argument(Arg::new(["--dry-run"]).store_true().help(
        "print what the update would do and the compatibility report; writes the \
release cache and a temporary snapshot outside the repository, never the \
repository",
    ));
    parser.colorize(colorize)
}
