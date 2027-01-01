#!/bin/sh
# Cargo test runner: if a test binary segfaults, run it again under gdb to show where.
# The exit status stays that of the first run.
"$@"
code=$?
if [ "$code" -eq 139 ]; then
    gdb -batch -ex run -ex 'thread apply all bt 30' --args "$@"
fi
exit "$code"
