#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

commit=c949477343c6fcdd984530d905f8b73f35951da8 # 9.2.2
valkey=$work/valkey
mkdir "$valkey" "$work/output"

git init --quiet "$valkey"
git -C "$valkey" fetch --quiet --depth 1 https://github.com/valkey-io/valkey "$commit"
git -C "$valkey" checkout --quiet FETCH_HEAD
sed -i '/^# parse arguments$/i source $::env(CHANGES)' "$valkey/tests/test_helper.tcl"
grep -qF 'source $::env(CHANGES)' "$valkey/tests/test_helper.tcl"

build_image <<<'RUN apt-get install --yes --no-install-recommends procps tcl'
build_server
run_offline --user "$(id -u):$(id -g)" --volume "$work:/work" --volume "$work/server:/server:ro" \
  --env CHANGES=/hotkeep/tests/valkey-tests/changes.tcl hotkeep-tests timeout -k 5 300 \
  tests/valkey-tests/run-files.sh /work/valkey /server/debug/hotkeep /work/output
python3 "$root/tests/valkey-tests/test_compare.py"
python3 "$root/tests/valkey-tests/compare.py" "$work/output" | report
