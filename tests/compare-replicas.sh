#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

valkey=$(sed -n 's/^valkey=//p' "$root/tests/run-on-valkey.sh")

build_image <<EOF
COPY --from=$valkey /usr/local/bin/valkey-server /usr/local/bin/
COPY --chmod=755 <<'WRAPPER' /usr/local/bin/valkey-with-limit
#!/bin/sh
exec valkey-server --save "" --repl-diskless-sync-delay 0 --repl-backlog-size 1mb \\
  \${MAX_MEMORY:+--maxmemory "\$MAX_MEMORY" --maxmemory-policy allkeys-lru} "\$@"
WRAPPER
EOF
build_server

run_tests --volume "$work/server:/server:ro" --env HOTKEEP_BIN=/server/debug/hotkeep \
  --env VALKEY_BIN=/usr/local/bin/valkey-with-limit \
  --env FIRST_SEED --env ROUNDS --env MOST_DIFFERENCES \
  hotkeep-tests timeout -k 5 "${TIME_LIMIT:-300}" cargo run --locked --package compare -- replicas
