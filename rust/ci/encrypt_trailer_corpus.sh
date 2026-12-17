#!/usr/bin/env bash
# Encrypt the private trailer corpus for CI and set its passphrase as the secret of the trailer-corpus environment.
#
#   rust/ci/encrypt_trailer_corpus.sh [--force] [--repo OWNER/NAME] PLAINTEXT_CORPUS
#
# The owner runs this once, and again whenever the corpus is rebuilt
# (docs/rust-port/GOLDENS.md). It
#   1. compresses the corpus (xz -9),
#   2. encrypts it with gpg, AES-256, SHA-512 key derivation, 65011712 iterations,
#      with a fresh random passphrase (`openssl rand -base64 48`),
#   3. checks that the result decrypts back to the same bytes,
#   4. sets the passphrase as the ENVIRONMENT secret TRAILER_CORPUS_PASSPHRASE of the
#      `trailer-corpus` environment with `gh secret set --env trailer-corpus`,
#   5. writes rust/crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg, and prints its
#      sha256.
# The passphrase lives only in a shell variable: gpg reads it from a file descriptor, gh from
# standard input. It is never printed, never in an argument list, never on disk. The plaintext
# path is not printed either, and no plaintext is written anywhere but a private temporary
# directory that is removed on every exit.
#
# FIRST, once, by the owner: the environment must exist with a deployment-branch policy that
# allows only main, or `gh secret set --env` fails. The documented GitHub REST sequence
# (docs/rust-port/GOLDENS.md, "One-time owner setup"):
#   gh api -X PUT repos/RodrigoFAbreu/workflow/environments/trailer-corpus \
#     --input - <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
#   gh api -X POST repos/RodrigoFAbreu/workflow/environments/trailer-corpus/deployment-branch-policies \
#     -f name=main -f type=branch
#
# Rotation window: from `gh secret set` until the new encrypted file is merged to main, the
# `Trailer corpus` workflow on main fails (the new passphrase does not open the old file).
# Pull requests are not affected, since the corpus does not run on them. Set the secret just
# before merging the pull request that carries the new file.
#
# The output is not overwritten without --force. Set WF_ENCRYPT_TMP to put the temporary
# directory elsewhere than $TMPDIR (it should be on disk, not tmpfs, for a 2.4 MB corpus either
# is fine).
set -euo pipefail
umask 077

repo=RodrigoFAbreu/workflow
force=0
src=
while [ $# -gt 0 ]; do
  case "$1" in
    --force) force=1 ;;
    --repo) shift; repo="${1:?--repo needs a value}" ;;
    -h|--help) sed -n '2,/^set -e/{/^set -e/!p}' "$0"; exit 0 ;;
    -*) echo "unknown option: $1" >&2; exit 2 ;;
    *) [ -z "$src" ] || { echo "one corpus path only" >&2; exit 2; }; src="$1" ;;
  esac
  shift
done
[ -n "$src" ] || { echo "usage: $0 [--force] [--repo OWNER/NAME] PLAINTEXT_CORPUS" >&2; exit 2; }
[ -f "$src" ] && [ -s "$src" ] || { echo "the corpus is not a non-empty file" >&2; exit 2; }
for tool in gpg xz openssl gh sha256sum; do
  command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 2; }
done

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="$here/../crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg"
out="$(cd "$(dirname "$out")" && pwd)/$(basename "$out")"
if [ -e "$out" ] && [ "$force" -ne 1 ]; then
  echo "refusing to overwrite the existing encrypted corpus (use --force)" >&2
  exit 1
fi

work="$(mktemp -d "${WF_ENCRYPT_TMP:-${TMPDIR:-/tmp}}/wf-corpus-enc.XXXXXX")"
export GNUPGHOME="$work/gnupg"
cleanup() {
  gpgconf --homedir "$GNUPGHOME" --kill gpg-agent >/dev/null 2>&1 || true
  rm -rf "$work"
  unset passphrase 2>/dev/null || true
}
trap cleanup EXIT
mkdir -m 700 "$GNUPGHOME"

passphrase="$(openssl rand -base64 48)"
[ "${#passphrase}" -eq 64 ] || { echo "the passphrase generator failed" >&2; exit 1; }

xz -9 -c -- "$src" > "$work/corpus.xz"

# printf is a builtin, so the passphrase is never an argument; fd 3 is a pipe.
gpg --batch --quiet --yes --pinentry-mode loopback --no-symkey-cache \
    --symmetric --cipher-algo AES256 --s2k-mode 3 --s2k-digest-algo SHA512 \
    --s2k-count 65011712 --compress-algo none --passphrase-fd 3 \
    --output "$work/corpus.xz.gpg" "$work/corpus.xz" 3< <(printf '%s' "$passphrase")

# The round trip: decrypting gives the same compressed bytes, which decompress to the corpus.
gpg --batch --quiet --pinentry-mode loopback --no-symkey-cache --passphrase-fd 3 \
    --decrypt "$work/corpus.xz.gpg" 3< <(printf '%s' "$passphrase") > "$work/roundtrip.xz"
cmp -s "$work/corpus.xz" "$work/roundtrip.xz" || { echo "round trip failed" >&2; exit 1; }
xz -dc "$work/roundtrip.xz" | cmp -s - "$src" || { echo "round trip failed" >&2; exit 1; }

# The secret first: if gh fails, the repository is left as it was.
printf '%s' "$passphrase" | gh secret set TRAILER_CORPUS_PASSPHRASE --env trailer-corpus --repo "$repo"

mv -f "$work/corpus.xz.gpg" "$out"
echo "wrote $out"
sha256sum "$out" | cut -d' ' -f1 | sed 's/^/sha256 /'
echo "environment secret TRAILER_CORPUS_PASSPHRASE (environment trailer-corpus) set on $repo; commit the encrypted file"
