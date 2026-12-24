#!/usr/bin/env bash
set -euo pipefail

head=$2
base=$(git merge-base "$1" "$head")
failed=0

entry() {
  git ls-tree "$1" -- "$2" | cut -f 1
}

names() {
  git show "$1:$2" | awk '/^#\[test\]/ { found = 1; next } found && /^fn / { sub(/\(.*/, "", $2); print $2 } { found = 0 }'
}

fail() {
  printf '%s: %q\n' "$1" "$2"
  failed=1
}

moved_to_required() {
  local name=${1##*/}
  local pending=tests/pending/tests/$name required=tests/required/tests/$name
  [[ $1 == "$pending" || $1 == "$required" ]] &&
    [[ -n $(entry "$base" "$pending") && -z $(entry "$head" "$pending") ]] &&
    [[ -z $(entry "$base" "$required") && $(entry "$head" "$required") == "$(entry "$base" "$pending")" ]]
}

implementation=()
tests=()
while IFS= read -r -d '' path; do
  case $path in
    tests/* | .github/*) moved_to_required "$path" || tests+=("$path") ;;
    README.md | LICENSE | .gitignore | Cargo.toml | Cargo.lock) ;;
    *) implementation+=("$path") ;;
  esac
done < <(git diff -z --no-renames --name-only "$base" "$head")

if ((${#implementation[@]} && ${#tests[@]})); then
  for path in "${implementation[@]}"; do fail 'implementation' "$path"; done
  for path in "${tests[@]}"; do fail 'changed together with the implementation' "$path"; done
fi

while IFS= read -r -d '' path; do
  if [[ -z $(entry "$head" "$path") ]]; then
    fail 'required file removed' "$path"
  elif [[ $path == *.rs ]]; then
    while read -r name; do
      fail "required test removed from $path" "$name"
    done < <(comm -23 <(names "$base" "$path" | sort) <(names "$head" "$path" | sort))
  elif [[ $path == *.planned ]]; then
    before=$(git show "$base:$path") after=$(git show "$head:$path")
    [[ $after =~ ^[0-9]+$ ]] && ((after >= before)) || fail "fewer than $before tests planned" "$path"
  fi
done < <(git ls-tree -r -z --name-only "$base" -- tests/required/tests/)

exit "$failed"
