#!/usr/bin/env bash
# The step of .github/workflows/trailer-corpus.yml: decrypt the committed corpus and run its test
# (docs/rust-port/GOLDENS.md). Run from the `rust` directory. That workflow runs on main only,
# on GitHub-hosted ephemeral runners, never on a fork or a pull request.
#
# - TRAILER_CORPUS_PASSPHRASE empty or unset: a misconfiguration (the environment secret is not
#   set), so the script fails with an ::error::.
# - Set: the encrypted file must exist and decrypt, or the step fails (gpg's own messages are
#   printed: they hold neither the passphrase nor plaintext); the test then runs with
#   WF_TRAILER_CORPUS_REQUIRED=1 (a missing corpus fails, never skips) and
#   WF_TRAILER_CORPUS_REDACT=1 (a failure names the record index and sha, no content).
# The passphrase reaches gpg through a file descriptor, never an argument, and is removed from
# this script's environment before cargo starts. The plaintext lives in a private directory
# under RUNNER_TEMP that is removed on every exit. Nothing here prints corpus bytes or traces
# commands.
set -euo pipefail
umask 077

passphrase="${TRAILER_CORPUS_PASSPHRASE:-}"
unset TRAILER_CORPUS_PASSPHRASE
if [ -z "$passphrase" ]; then
  echo "::error::TRAILER_CORPUS_PASSPHRASE is empty: the secret is not set on the" \
       "trailer-corpus environment (docs/rust-port/GOLDENS.md); the trailer corpus test did NOT run"
  exit 1
fi

enc="${TRAILER_CORPUS_ENCRYPTED:-crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg}"
[ -f "$enc" ] || { echo "::error::the encrypted trailer corpus $enc is missing"; exit 1; }

work="$(mktemp -d "${RUNNER_TEMP:?RUNNER_TEMP is not set}/trailer-corpus.XXXXXX")"
export GNUPGHOME="$work/gnupg"
trap 'gpgconf --homedir "$GNUPGHOME" --kill gpg-agent >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
mkdir -m 700 "$GNUPGHOME"

if ! gpg --batch --quiet --pinentry-mode loopback --no-symkey-cache --passphrase-fd 3 \
     --decrypt "$enc" 3< <(printf '%s' "$passphrase") > "$work/corpus.xz" 2> "$work/gpg.err"; then
  echo "::error::the trailer corpus did not decrypt (wrong TRAILER_CORPUS_PASSPHRASE, or a corrupt file); gpg said:"
  cat "$work/gpg.err"
  exit 1
fi
unset passphrase
xz -dc "$work/corpus.xz" > "$work/trailers.jsonl" \
  || { echo "::error::the decrypted trailer corpus did not decompress"; exit 1; }
rm -f "$work/corpus.xz"

WF_TRAILER_CORPUS="$work/trailers.jsonl" WF_TRAILER_CORPUS_REQUIRED=1 WF_TRAILER_CORPUS_REDACT=1 \
  cargo test --locked -p workflow-core --test trailer_corpus
