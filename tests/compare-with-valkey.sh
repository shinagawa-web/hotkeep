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
  --env FIRST_SEED --env SEQUENCES --env MOST_DIFFERENCES \
  hotkeep-tests timeout -k 5 "${TIME_LIMIT:-120}" sh -c \
  'cargo run --locked --package compare &&
    SEQUENCES=100 cargo run --locked --package compare -- clusters open &&
    SEQUENCES=5 cargo run --locked --package compare -- clusters moved &&
    SEQUENCES=30 cargo run --locked --package compare -- clusters replicas'
