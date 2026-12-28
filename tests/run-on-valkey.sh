#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

valkey=valkey/valkey:9.2.2@sha256:4f4df4329a2987d49cc51196136f523cbba2f8bd331cca23a7d85ca058e2d28d

build_image <<EOF
COPY --from=$valkey /usr/local/bin/valkey-server /usr/local/bin/
COPY --chmod=755 <<'WRAPPER' /usr/local/bin/valkey-for-tests
#!/bin/sh
exec valkey-server "\$@" --bind 127.0.0.1 --save "" --client-output-buffer-limit normal 64mb 0 0 \\
  \${MAX_MEMORY:+--maxmemory "\$MAX_MEMORY" --maxmemory-policy allkeys-lru} \\
  \${PASSWORD:+--requirepass "\$PASSWORD"}
WRAPPER
EOF

run_tests --env SERVER_BIN=/usr/local/bin/valkey-for-tests \
  hotkeep-tests timeout -k 5 120 \
  sh -c 'exec cargo test --locked --package pending --package required --tests --no-fail-fast 2>&1' |
  tee "$work/output"
compare_with_planned "$work/output" pending required
