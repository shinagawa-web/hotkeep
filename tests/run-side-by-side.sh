#!/bin/sh
set -eu

cargo test --locked "$@" --tests --no-run >/tmp/built 2>&1 || {
  cat /tmp/built
  exit 1
}
# The files of the required tests are built into a few programs, which saves most of
# the linking. Each file still runs in a process of its own, with a server of its own.
sed -n 's/^ *Executable \(tests\|groups\)\/\(.*\)\.rs (\(.*\))$/\1 \2 \3/p' /tmp/built |
  while read -r kind name program; do
    if [ "$kind" = tests ]; then
      echo "$name $program"
    else
      "$program" --list --format terse | sed -n "s|::.*: test\$| $program|p" | uniq
    fi
  done | sort >/tmp/all-files
# A long file that starts late makes the whole run longer, so the longest start first.
# Names that are gone do no harm, and files that are not in the list start after it.
awk 'NR == FNR { place[$1] = NR; next } { print ($1 in place ? place[$1] : 1e6), $0 }' \
  "$(dirname "$0")/longest-files" /tmp/all-files | sort -s -n -k 1,1 | cut -d ' ' -f 2- >/tmp/files
xargs -P 16 -n 2 sh -c '
  tests=$("$1" --list --format terse | sed -n "s/^\($0::.*\): test\$/\1/p")
  timeout -k 5 60 "$1" --exact $tests >"/tmp/$0.output" 2>&1 || echo "$0" >>/tmp/failed
' </tmp/files
for output in /tmp/*.output; do
  echo "     Running tests/$(basename "$output" .output).rs"
  cat "$output"
done
if [ -e /tmp/failed ]; then
  echo 'Failed or stopped after 60 seconds:'
  cat /tmp/failed
  exit 1
fi
