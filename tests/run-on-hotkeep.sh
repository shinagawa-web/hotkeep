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
run_tests --volume "$work/server:/server:ro" --env SERVER_BIN=/server/debug/hotkeep \
  hotkeep-tests timeout -k 5 420 sh -c '
    cargo test --locked --package pending --tests --no-run
    for name; do
      echo "=== $name"
      timeout -k 5 30 cargo test --locked --package pending --test "$name"
    done
  ' sh $(cut -d " " -f 1 "$work/planned") >"$work/pending" 2>&1 || true

{
  printf 'Pending tests that pass, which do not count for this check:\n\n'
  while read -r name count; do
    passed=$(awk -v name="$name" '/^=== / { found = $2 == name } found && /^test .* ok$/' "$work/pending" | wc -l)
    echo "    $name: $passed of $count"
  done <"$work/planned"
} | report
