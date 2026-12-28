#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

if nothing_to_run | report; then
  exit
fi

build_image </dev/null
build_server
run_required_tests

planned pending >"$work/planned"
if [ ! -s "$work/planned" ]; then
  exit
fi
run_tests --volume "$work/server:/server:ro" --env SERVER_BIN=/server/debug/hotkeep \
  hotkeep-tests timeout -k 5 420 \
  tests/run-side-by-side.sh --package pending >"$work/pending" 2>&1 || true

{
  printf 'Pending tests that pass, which do not count for this check:\n\n'
  while read -r name count; do
    passed=$(awk -v name="tests/$name.rs" '/^ *Running tests\// { found = $2 == name } found && /^test .* ok$/' "$work/pending" | wc -l)
    echo "    $name: $passed of $count"
  done <"$work/planned"
} | report
