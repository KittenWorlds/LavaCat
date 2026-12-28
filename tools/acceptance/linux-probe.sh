#!/usr/bin/env bash
# Run the same mandatory gate on both Linux ABIs. On failure only, trace the
# content-free probe. Never log arguments, environment, paths or addresses.
set -eu -o pipefail
export LAVACAT_REQUIRE_LINUX_SANDBOX=1
if cargo test --locked --release -p lavacat-sandbox-linux -- --nocapture; then
    exit 0
fi

probe="${CARGO_TARGET_DIR:-target}/release/lavacat-linux-probe"
if [[ -x "$probe" ]] && command -v strace >/dev/null; then
    echo "Linux sandbox startup operations and errno (diagnostic only)"
    strace -f -qq -e trace=unshare,close_range,capset,capget,pidfd_open,pidfd_send_signal,prctl,clone,clone3,execve,execveat,seccomp,prlimit64,openat,readlink,statx,newfstatat,poll,ppoll,wait4 \
        "$probe" 2>&1 | sed -nE \
        -e 's/^(\[pid +[0-9]+\] +)?([a-z_0-9]+)\(.*\) += -1 ([A-Z0-9]+) .*/\2 \3/p' \
        -e 's/^(\[pid +[0-9]+\] +)?(unshare|close_range|capset|capget|pidfd_open|pidfd_send_signal|prctl|clone|clone3|execve|execveat|seccomp|prlimit64)\(.*\) += [0-9]+.*/\2 passed/p' || true
fi
# Never replace the original test result with a traced retry.
exit 1
