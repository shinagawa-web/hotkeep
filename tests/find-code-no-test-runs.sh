#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

if nothing_to_run | report; then
  exit
fi

build_image <<<'RUN rustup component add llvm-tools'
build_server --env LLVM_PROFILE_FILE=/dev/null \
  --env RUSTFLAGS='-C instrument-coverage -C llvm-args=-runtime-counter-relocation \
    -C llvm-args=-instrprof-atomic-counter-update-all'

mkdir "$work/profile"
chmod 777 "$work/profile"
run_required_tests --volume "$work/profile:/profile" --env LLVM_PROFILE_FILE=/profile/%p%c.profraw

run_tests --volume "$work/server:/server:ro" --volume "$work/profile:/profile" hotkeep-tests sh -c '
  tools=$(echo "$(rustc --print sysroot)"/lib/rustlib/*/bin)
  "$tools/llvm-profdata" merge --sparse /profile/*.profraw --output /profile/merged
  "$tools/llvm-cov" export --instr-profile /profile/merged /server/debug/hotkeep
' >"$work/coverage"

jq --raw-output '
  [.data[].functions[] | .filenames as $files | .regions[] | select(.[7] == 0)
    | {file: $files[.[5]], place: .[:4], count: .[4]}
    | select(.file | startswith("/hotkeep/"))]
  | group_by([.file, .place])[]
  | select(all(.count == 0))
  | [.[0].file[9:], .[0].place[]] | @tsv
' "$work/coverage" >"$work/never-run"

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
