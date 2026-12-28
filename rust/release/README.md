# Releases of the Rust programs

Nothing is released yet. Run the commands from the repository root.

| File | What it does |
|---|---|
| `package_rust.py` | Builds one program from a clean checkout, with `cargo --offline`, and packs it with `SHA256SUMS` |
| `check_package.py` | Checks the packed program, which it runs without a network; compares two builds; checks that a version is new |
| `shipped_cases.py` | Runs the recorded parity cases with the packed program (data: `shipped_cases.json`) |
| `rust-release.yml` | The release workflow. GitHub runs it only from `.github/workflows/` |
| `publish_draft.sh` | The owner's command: checks the draft of a run, and publishes it if all is good |
| `repository/*.json` | The two tag rules and the environment, as GitHub's REST API takes them |

```bash
(cd rust && cargo fetch --locked)
python3 rust/release/package_rust.py --component C --version X.Y.Z --out DIR
python3 rust/release/check_package.py check --dir DIR --component C --version X.Y.Z --commit SHA
python3 rust/release/check_package.py same DIR1 DIR2
python3 rust/release/check_package.py newer --component C --version X.Y.Z --tags FILE
python3 rust/release/shipped_cases.py --component C --program PATH
python3 -m unittest discover -s rust/release -p 'test_*.py'
```

`C` is `workflow`, `workflow-manager` or `workflow-controller`.

`cargo fetch`, the workflow's tools and `gh` use the network. `package_rust.py` fetches nothing, but
only cargo is told so: the build as a whole is not cut off. It refuses every cargo config file that
cargo would read (`.cargo/config.toml` or `.cargo/config` in `rust/` and each folder above it, and both
names in `CARGO_HOME`), whatever is in it: move yours away for a release.

`check` alone cannot know that the program comes from the commit, compiler and crates that the archive
names: the second build, the recorded cases and the signature say that.

## Before the workflow is activated (the owner, once)

The settings come first: a run that names an environment that does not exist creates it without rules.
Both files with `49516641` name the owner by that id (`gh api user --jq .id` prints it).

```bash
repo=RodrigoFAbreu/workflow
data=rust/release/repository
gh api -X POST "repos/$repo/rulesets" --input "$data/ruleset-rs-tags.json"
gh api -X POST "repos/$repo/rulesets" --input "$data/ruleset-rs-tags-creation.json"
gh api -X PUT "repos/$repo/environments/rust-release" --input "$data/environment-rust-release.json"
gh api -X POST "repos/$repo/environments/rust-release/deployment-branch-policies" --input "$data/environment-rust-release-branch.json"
```

Administrators can bypass the rules of an environment unless it is set otherwise, and the API's
documentation has no field for it: clear "Allow administrators to bypass configured protection rules"
on the environment's settings page.

Read them back, and compare with the files:

```bash
for name in rs-tags rs-tags-creation; do
  id="$(gh api "repos/$repo/rulesets" --jq ".[] | select(.name == \"$name\") | .id")"
  gh api "repos/$repo/rulesets/$id" --jq '{name, target, enforcement, conditions, bypass_actors, rules}'
done
gh api "repos/$repo/environments/rust-release" --jq '{can_admins_bypass, protection_rules, deployment_branch_policy}'
gh api "repos/$repo/environments/rust-release/deployment-branch-policies" --jq '[.branch_policies[] | {name, type}]'
gh api "repos/$repo/immutable-releases" --jq .enabled
```

- `rs-tags`: active, no bypass, nobody moves or deletes an `rs-*` tag.
- `rs-tags-creation`: active, only the owner creates one.
- The environment: `can_admins_bypass` is `false`, the owner is the reviewer, `main` is the only branch.
- Immutable releases: `true`.

Then activate the workflow, with the commit of the attestation action in place of `SHA-TO-FILL-IN`. Move
the file, do not copy it: the tests read the one that is active, and fail when both exist.

```bash
git mv rust/release/rust-release.yml .github/workflows/rust-release.yml
```

## A release (the owner)

Start the workflow on `main`, first as a dry run. Without the dry run it waits before `attest`: approve
it there. Then it makes the draft.

```bash
repo=RodrigoFAbreu/workflow component=workflow-manager version=X.Y.Z run=RUN_ID
tag="rs-$component-v$version"
```

Then, in a clean checkout of the run's commit, one command checks the draft and publishes it. It stops
at the first check that fails, and publishes only the files that it checked:

```bash
bash rust/release/publish_draft.sh "$component" "$version" "$run"
```

GitHub cannot compare and publish in one step: some seconds lie between the two, and the job `read-back`
is the check for them.

Do not publish on the web page, where a release becomes the latest one by default.

A version must be above the newest published one of its program: `gate`, `draft` and this command each
look. For a version that is below on purpose, give that newest number, in the workflow's field
`older-than` and as `--older-than X.Y.Z` at the end of this command. `LAST_PYTHON` in
`check_package.py` counts as published: set it by hand to the Python releases of the Manager and the
Controller, which are in other repositories.
`draft` does not know `LAST_PYTHON`: where a published Rust version lies between
the two, it refuses a version that `gate` let through.

`gh release download` without a tag takes the latest release, and that must stay the Workflow's. Then
look at the tag's commit, which is the run's, at the latest release, which is `v…`, and at the job
`read-back`, which must be green:

```bash
gh api "repos/$repo/commits/tags/$tag" --jq .sha
gh api "repos/$repo/releases/latest" --jq .tag_name
gh run list --repo "$repo" --workflow rust-release.yml --event release --limit 1
```

- If an `rs-` release is the latest: `gh release edit vX.Y.Z --repo "$repo" --latest`, with the newest
  Workflow release.
- A draft that is not good: `gh release delete "$tag" --repo "$repo"`, and start again.
- A tag without a published release blocks only its own number, however high it is: take the next number.
  To free the number, disable the ruleset `rs-tags`, delete the tag, and enable the ruleset again.
- A published release is never changed. The next version replaces it.

## A download (every user)

`gh` must be logged in. Nothing is unpacked before both checks passed; `tar` runs only then.

```bash
repo=RodrigoFAbreu/workflow component=workflow-manager version=X.Y.Z
```

```bash
(
  set -euo pipefail
  tag="rs-$component-v$version"
  archive="$component-$version-x86_64-linux.tar.gz"
  gh release download "$tag" --repo "$repo"
  commit="$(gh api "repos/$repo/commits/tags/$tag" --jq .sha)"
  gh attestation verify "$archive" --repo "$repo" --signer-workflow "$repo/.github/workflows/rust-release.yml" --source-ref refs/heads/main --source-digest "$commit"
  sha256sum -c --strict SHA256SUMS
  tar -xzf "$archive"
)
```

## To try with the first release, on a draft

The tests use stand-ins for `gh` and GitHub. These points need GitHub itself:

- Both rulesets and the environment are taken as they are in the files, and read back equal.
  If `rs-tags-creation` is refused because of its bypass actor of type `User`, name the repository role
  of administrators there instead (`"actor_type": "RepositoryRole"`).
- The run waits once, before `attest`, and `draft` goes on after that approval.
- `draft` makes a draft while the tag rules are active, and makes no tag.
- A tag name that does not exist gives an empty list and no error (`matching-refs`).
- The archive is attested with the permissions of `attest`, and verified with the options above.
- `publish_draft.sh` works on the draft: its download, its commit and the `digest` of its files in the
  list of releases, and the line `checked sha256=` in the log of the job `check`.
- GitHub's build image has no cargo config file in `CARGO_HOME` (`package_rust.py` names it if so).
- After publishing: `publish_draft.sh` has created the tag at the run's commit, `releases/latest` still
  names a Workflow release, and `read-back` runs, with its permissions, and is green.

## Not decided or not done

- Where the releases live, and their tags (the workflow assumes `rs-` tags here).
- The first version numbers. No component has the `CHANGELOG.md` that the workflow reads.
- The licence of our own code. `LICENSES.txt` has the texts of the crates and our notices for derived
  code, and no licence for the rest.
- The minimum glibc (2.35 is assumed).
- Whether target repositories commit the `workflow` program.
- The GitHub settings above, and the commit of the attestation action (`SHA-TO-FILL-IN`).
- `shipped_cases.json` covers the Manager and the Controller, not `workflow`.
- The Controller's set admits one Workflow release, 2.29.22, with a stand-in for the Manager. No
  recorded case runs a packed Manager and a packed Controller together.
