#!/usr/bin/env bash
# state_writer: false

if [[ ${WORKFLOW_PRIVATE_EXECUTABLE+x} ]]; then
  bin=$WORKFLOW_PRIVATE_EXECUTABLE
  unset WORKFLOW_PRIVATE_EXECUTABLE
  [[ $bin = /* ]] || bin="$PWD/$bin"
else
  root=$(git rev-parse --show-toplevel 2>/dev/null) || root=$PWD
  bin="$root/scripts/workflow"
fi

if [[ ! -e $bin ]]; then
  printf '%s: No such file or directory\n' "$bin" >&2
  exit 1
fi
if [[ ! -f $bin ]]; then
  printf '%s: Not a regular file\n' "$bin" >&2
  exit 1
fi
if [[ ! -x $bin ]]; then
  printf '%s: Permission denied\n' "$bin" >&2
  exit 1
fi
shopt -s execfail
exec -a "$0" "$bin" prepare-review "$@"
exit 1
