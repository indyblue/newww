#!/bin/bash
# The tests of the workspace, side by side. With --engine also all of test262, for changes to
# crates/js, crates/regexp or crates/syntax. Before a release, also set
# STRESS_COUNT=2000 STRESS_TIME=300 for the longer stress test.
set -euo pipefail
cd "$(dirname "$0")/.."

# Runs a command. Shows how long it took, and its output if it failed.
step() {
  local name=$1 start=$SECONDS out code=0
  shift
  out=$("$@" 2>&1) || code=$?
  if [ $code = 0 ]; then
    echo "$((SECONDS - start)) s  $name"
  else
    echo "$out"
    echo "$((SECONDS - start)) s  $name FAILED"
  fi
  return $code
}
export -f step

test262() {
  step 'build test262' cargo build --release -p nw-test262
  step test262 "${CARGO_TARGET_DIR:-target}/release/nw-test262" --diff crates/test262/known-failures.txt
}

workspace() {
  step 'build tests' cargo test --workspace --no-run
  # Four at a time, as most have threads of their own.
  cargo test --workspace --no-run 2>&1 | sed -n 's/^ *Executable .*(\(.*\))$/\1/p' |
    xargs -P 4 -I{} bash -c 'step "$(basename "{}")" "{}"'
}

workspace &
jobs=($!)
if [ "${1-}" = --engine ]; then
  test262 &
  jobs+=($!)
fi
code=0
for job in "${jobs[@]}"; do
  wait "$job" || code=1
done
exit $code
