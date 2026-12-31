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
# Only the crate of the server gets counters, not the crates it uses: the list
# below shows no code of those, and their counters take processor time.
build_all --env LLVM_PROFILE_FILE=/dev/null \
  --env SERVER_FLAGS='-C lto=off -C instrument-coverage -C llvm-args=-runtime-counter-relocation'\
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
    | {file: $files[.[5]], place: .[:4], count: .[4], runs: (.[4] > 0 and .[4] < 1e18)}
    | select(.file | startswith("/hotkeep/"))
'
echo "$places | select(.count > 0)
  | [if .runs then \"run\" else \"below\" end, .file[9:], .place[]] | @tsv" >"$work/find-signs.jq"
jq --raw-output "[$places]"'
  | group_by([.file, .place])[]
  | select(any(.runs) | not)
  | [.[0].file[9:], .[0].place[]] | @tsv
' "$work/coverage" >"$work/never-run"

list_never_run() {
  rm -f "$work/code" "$work/allowed"
  LC_ALL=C awk -F '\t' -v root="$root" -v work="$work" '
    !($1 in known) {
      known[$1]
      path = root "/" $1
      for (line = 1; (getline text <path) > 0; line++) lines[$1, line] = text
      close(path)
    }
    {
      text = lines[$1, $2]
      is_one_byte = $2 == $4 && $3 + 1 == $5
      list = is_one_byte && index("?}", substr(text, $3, 1)) ? "allowed" : "code"
      print "    " $1 ":" $2 ":" $3 ": " text >(work "/" list)
    }
  ' "$work/never-run"
}

# Some counts are the difference of two counters. A server that is killed between
# the two leaves a difference of -1, which can hide a run in another server.
# So the places that seem never to run are looked up again with another weight for
# each server. Then a run and a difference of -1 no longer add up to zero, a sum
# above zero is a run, and only a sum below zero needs a look at fewer servers.
export_groups() {
  run_tests --volume "$work/server:/server:ro" --volume "$work/profile:/profile:ro" \
    --volume "$work/groups:/groups" hotkeep-coverage sh -c '
    export tools=$(echo "$(rustc --print sysroot)"/lib/rustlib/*/bin)
    printf "%s\0" /groups/*.servers | xargs -0 -P "$(nproc)" -n 1 sh -ec '\''
      merged=/tmp/$(basename "$0")
      "$tools/llvm-profdata" merge --sparse --input-files="$0" --output "$merged"
      "$tools/llvm-cov" export --instr-profile "$merged" /server/debug/hotkeep >"${0%.servers}.json"
      rm "$merged"
    '\''
  '
}

look_at_servers() {
  local group profiles next
  mkdir "$work/groups" "$work/next"
  chmod 777 "$work/groups"
  profiles=("$work"/profile/*.profraw)
  printf '%s\n' "${profiles[@]##*/}" |
    awk 'BEGIN { srand(1) } { print int(1 + rand() * 1000000) ",/profile/" $0 }' \
      >"$work/groups/0.servers"
  : >"$work/run"
  while :; do
    export_groups
    for group in "$work"/groups/*.json; do
      jq --raw-output --from-file "$work/find-signs.jq" "$group" | LC_ALL=C sort -u >"$group.signs"
      sed -n 's/^run\t//p' "$group.signs" >>"$work/run"
    done
    LC_ALL=C sort -u -o "$work/run" "$work/run"
    LC_ALL=C sort "$work/never-run" | LC_ALL=C comm -23 - "$work/run" >"$work/left"
    for group in "$work"/groups/*.servers; do
      sed -n 's/^below\t//p' "${group%.servers}.json.signs" |
        LC_ALL=C comm -12 - "$work/left" >"$work/below"
      if [ -s "$work/below" ] && [ "$(wc -l <"$group")" -gt 1 ]; then
        split --number=l/8 --elide-empty-files --additional-suffix=.servers \
          "$group" "$work/next/$(basename "$group" .servers)-"
      fi
    done
    rm "$work"/groups/*
    next=("$work"/next/*.servers)
    [ "${#next[@]}" -gt 0 ] || break
    mv "${next[@]}" "$work/groups"
  done
  sort -t $'\t' -k 1,1 -k 2,2n -k 3,3n "$work/left" >"$work/never-run"
}

list_never_run
if [ -e "$work/code" ]; then
  look_at_servers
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
