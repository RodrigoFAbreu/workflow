#!/usr/bin/env bash
# state_writer: false

if [[ ${WORKFLOW_PRIVATE_EXECUTABLE+x} ]]; then
  bin=$WORKFLOW_PRIVATE_EXECUTABLE
  unset WORKFLOW_PRIVATE_EXECUTABLE
  [[ $bin = /* ]] || bin="$PWD/$bin"
else
  # The nearest folder at or above the current one with a `.git`, when both belong to this user,
  # else the current one.
  root=$PWD
  # The `x` keeps a newline at the end of the name.
  if top=$(pwd -P 2>/dev/null && printf x); then
    top=${top%$'\nx'}
    top=${top%/}
    while :; do
      if [[ -d $top/.git || -f $top/.git ]]; then
        [[ -O ${top:-/} && -O $top/.git ]] && root=$top
        break
      fi
      [[ $top ]] || break
      top=${top%/*}
    done
  fi
  bin="${root%/}/scripts/workflow"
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
