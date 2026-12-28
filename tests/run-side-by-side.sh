#!/bin/sh
set -eu

cargo test --locked "$@" --tests --no-run >/tmp/built 2>&1 || {
  cat /tmp/built
  exit 1
}
sed -n 's/^ *Executable tests\/\(.*\)\.rs (\(.*\))$/\1 \2/p' /tmp/built |
  xargs -P 4 -n 2 sh -c 'timeout -k 5 60 "$1" >"/tmp/$0.output" 2>&1 || echo "$0" >>/tmp/failed'
for output in /tmp/*.output; do
  echo "     Running tests/$(basename "$output" .output).rs"
  cat "$output"
done
if [ -e /tmp/failed ]; then
  echo 'Failed or stopped after 60 seconds:'
  cat /tmp/failed
  exit 1
fi
