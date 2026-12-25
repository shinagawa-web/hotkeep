#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

valkey=$(sed -n 's/^valkey=//p' "$root/tests/run-on-valkey.sh")

build_image <<EOF
COPY --from=$valkey /usr/local/bin/valkey-server /usr/local/bin/
EOF
build_server

run_tests --volume "$work/server:/server:ro" --env HOTKEEP_BIN=/server/debug/hotkeep \
  --env VALKEY_BIN=/usr/local/bin/valkey-server \
  hotkeep-tests timeout -k 5 120 cargo run --locked --package compare
