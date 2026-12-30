#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

if nothing_to_run | report; then
  exit
fi

build_coverage_image() {
  printf '%s\n' "$@" | timeout -k 5 300 docker build --quiet --tag hotkeep-coverage -
}

build_coverage_image "FROM $rust" 'RUN rustup component add llvm-tools' &
coverage_image=$!
build_all --env LLVM_PROFILE_FILE=/dev/null \
  --env RUSTFLAGS='-C instrument-coverage -C llvm-args=-runtime-counter-relocation'\
' -C llvm-args=-instrprof-atomic-counter-update-all'

mkdir "$work/profile"
chmod 777 "$work/profile"
run_required_tests --volume "$work/profile:/profile" --env LLVM_PROFILE_FILE=/profile/%p%c.profraw

wait "$coverage_image"
run_tests --volume "$work/server:/server:ro" --volume "$work/profile:/profile" hotkeep-coverage sh -c '
  tools=$(echo "$(rustc --print sysroot)"/lib/rustlib/*/bin)
  "$tools/llvm-profdata" merge --sparse /profile/*.profraw --output /tmp/merged
  "$tools/llvm-cov" export --instr-profile /tmp/merged /server/debug/hotkeep
' >"$work/coverage"

# llvm-cov shows a count below zero as a number near 2^63.
places='
  .data[].functions[] | .filenames as $files | .regions[] | select(.[7] == 0)
    | {file: $files[.[5]], place: .[:4], runs: (.[4] > 0 and .[4] < 1e18)}
    | select(.file | startswith("/hotkeep/"))
'
echo "$places | select(.runs) | [.file[9:], .place[]] | @tsv" >"$work/find-run.jq"
jq --raw-output "[$places]"'
  | group_by([.file, .place])[]
  | select(any(.runs) | not)
  | [.[0].file[9:], .[0].place[]] | @tsv
' "$work/coverage" >"$work/never-run"

list_never_run() {
  local file line column end_line end_column text list
  rm -f "$work/code" "$work/allowed"
  while IFS=$'\t' read -r file line column end_line end_column; do
    text=$(sed -n "${line}p" "$root/$file")
    list=code
    if [ "$line:$((column + 1))" = "$end_line:$end_column" ]; then
      case $(printf '%s' "$text" | cut -b "$column") in
        '?' | '}') list=allowed ;;
      esac
    fi
    echo "    $file:$line:$column: $text" >>"$work/$list"
  done <"$work/never-run"
}

# Some counts are the difference of two counters. A server that is killed between
# the two leaves a difference of -1, which can hide a run in another server.
# So the places that seem never to run are looked up again in each server alone.
look_at_each_server() {
  build_coverage_image 'FROM hotkeep-coverage' \
    'RUN apt-get update && apt-get install --yes --no-install-recommends jq' >&2
  run_tests --volume "$work/server:/server:ro" --volume "$work/profile:/profile:ro" \
    --volume "$work/find-run.jq:/find-run.jq:ro" hotkeep-coverage sh -c '
    set -e
    export tools=$(echo "$(rustc --print sysroot)"/lib/rustlib/*/bin)
    printf "%s\0" /profile/*.profraw | xargs -0 -P "$(nproc)" -n 1 sh -ec '\''
      profile=/tmp/$(basename "$0")
      "$tools/llvm-profdata" merge --sparse "$0" --output "$profile"
      "$tools/llvm-cov" export --instr-profile "$profile" /server/debug/hotkeep >"$profile.json"
      jq --raw-output --from-file /find-run.jq "$profile.json" >"$profile.run"
      rm "$profile" "$profile.json"
    '\''
    sort -u /tmp/*.run
  ' | LC_ALL=C sort >"$work/run"
  LC_ALL=C sort "$work/never-run" | LC_ALL=C comm -23 - "$work/run" |
    sort -t $'\t' -k 1,1 -k 2,2n -k 3,3n >"$work/left"
  mv "$work/left" "$work/never-run"
}

list_never_run
if [ -e "$work/code" ]; then
  look_at_each_server
  list_never_run
fi

{
  if [ -e "$work/allowed" ]; then
    printf 'Error returns of ? and closing braces that no required test reaches, which do not fail this check:\n\n'
    cat "$work/allowed"
    echo
  fi
  if [ -e "$work/code" ]; then
    printf 'Code that no required test runs:\n\n'
    cat "$work/code"
  else
    echo 'The required tests run all of the code.'
  fi
} | report
[ ! -e "$work/code" ]
