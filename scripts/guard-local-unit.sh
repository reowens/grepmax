#!/usr/bin/env bash
# Start the existing guard inside a fresh, delegated user unit on Linux.
set -euo pipefail
guard=$(realpath "$(dirname "$0")/guard-local-operation.py")
unit="gmax-guard-$(cat /proc/sys/kernel/random/uuid).service"
exec systemd-run --user --collect --wait --pipe --expand-environment=no --unit="$unit" \
  --property=Delegate=memory --property=DelegateSubgroup=supervisor \
  --property=Nice=10 --property=MemorySwapMax=0 --working-directory="$PWD" \
  --setenv=PATH="$PATH" /bin/bash -ceu '
    unit=$1
    shift
    relative=$(sed -n "s/^0:://p" /proc/self/cgroup)
    [[ "$relative" == /*/"$unit"/supervisor ]] || exit 1
    parent="/sys/fs/cgroup${relative%/supervisor}"
    [[ -z "$(cat "$parent/cgroup.procs")" ]] || exit 1
    grep -qw memory "$parent/cgroup.controllers" || exit 1
    echo +memory > "$parent/cgroup.subtree_control"
    exec /usr/bin/python3 "$@"
  ' guard-unit "$unit" "$guard" "$@"
