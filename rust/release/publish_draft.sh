#!/usr/bin/env bash
# Check the draft that a run of rust-release.yml made, and publish it if every check is good.
#
#   bash rust/release/publish_draft.sh COMPONENT VERSION RUN_ID [--older-than X.Y.Z]
#
# It runs in a clean checkout of the run's commit, and stops at the first check that fails.
# `--older-than` names the newest published version, when this one is below it on purpose.
set -euo pipefail
trap 'echo "publish_draft.sh: stopped at line $LINENO" >&2' ERR

case "$#:${4:-}" in
  3: | 5:--older-than) ;;
  *) sed -n 4p "$0" >&2; exit 2 ;;
esac
repo=RodrigoFAbreu/workflow component="$1" version="$2" run="$3"
tag="rs-$component-v$version"
cd "$(dirname "$0")/../.."

[ "$(gh run view "$run" --repo "$repo" --json workflowName,headBranch,event,conclusion --jq '"\(.workflowName), \(.headBranch), \(.event), \(.conclusion)"')" = "Rust release, main, workflow_dispatch, success" ]
commit="$(gh run view "$run" --repo "$repo" --json headSha --jq .headSha)"
[ "$(git rev-parse HEAD)" = "$commit" ]
changes="$(git status --porcelain)"
[ "$changes" = "" ]
[ "$(gh api "repos/$repo/immutable-releases" --jq .enabled)" = true ]
[ "$(gh api "repos/$repo/git/matching-refs/tags/$tag" --jq "[.[] | select(.ref == \"refs/tags/$tag\")] | length")" = 0 ]

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
draft="$work/draft"
archive="$draft/$component-$version-x86_64-linux.tar.gz"
gh release download "$tag" --repo "$repo" --dir "$draft"
# The signature comes first: `check` runs the program.
gh attestation verify "$archive" --repo "$repo" --signer-workflow "$repo/.github/workflows/rust-release.yml" --source-ref refs/heads/main --source-digest "$commit"
checked="$(gh run view "$run" --repo "$repo" --log | awk -F '\t' '$1 == "check"' | grep -oE 'checked sha256=[0-9a-f]{64}')"
[ "$checked" = "checked sha256=$(sha256sum "$archive" | cut -d ' ' -f 1)" ]
python3 rust/release/check_package.py check --dir "$draft" --component "$component" --version "$version" --commit "$commit" --tag "$tag"
gh release list --repo "$repo" --exclude-drafts --limit 1000 --json tagName --jq '.[].tagName' > "$work/tags"
python3 rust/release/check_package.py newer --component "$component" --version "$version" --tags "$work/tags" "${@:4}"

# There is one draft of this name, for this commit, and its files are the ones checked above.
wanted="$(cd "$draft"; echo "$commit"; sha256sum -- * | sed 's/^/sha256:/')"
found="$(gh api --paginate "repos/$repo/releases?per_page=100" --jq ".[] | select(.draft and .tag_name == \"$tag\") | .target_commitish, (.assets | sort_by(.name)[] | \"\(.digest)  \(.name)\")")"
[ "$found" = "$wanted" ]
gh release edit "$tag" --repo "$repo" --draft=false --latest=false
echo "$tag is published, at $commit"
