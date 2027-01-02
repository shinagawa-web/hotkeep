#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

valkey=valkey/valkey:9.2.2@sha256:4f4df4329a2987d49cc51196136f523cbba2f8bd331cca23a7d85ca058e2d28d

fetch_crates
build_tests pending required &
tests=$!
build_image <<EOF
COPY --from=$valkey /usr/local/bin/valkey-server /usr/local/bin/
COPY --chmod=755 <<'WRAPPER' /usr/local/bin/valkey-for-tests
#!/bin/sh
case "\${1:---}" in
  --*) file= ;;
  *) file=\$1; shift ;;
esac
exec valkey-server \${file:+"\$file"} --bind 127.0.0.1 --protected-mode yes --save "" --client-output-buffer-limit normal 64mb 0 0 \\
  --repl-diskless-sync-delay 0 --repl-diskless-load swapdb --dual-channel-replication-enabled yes \\
  \${MAX_MEMORY:+--maxmemory "\$MAX_MEMORY" --maxmemory-policy allkeys-lru} \\
  \${PASSWORD:+--requirepass "\$PASSWORD"} "\$@"
WRAPPER
EOF

wait "$tests"
chmod -R a+rwX "$work/tests"
run_tests --env SERVER_BIN=/usr/local/bin/valkey-for-tests \
  --volume "$work/tests:/tests" --env CARGO_TARGET_DIR=/tests \
  hotkeep-tests timeout -k 5 300 \
  tests/run-side-by-side.sh --package pending --package required | tee "$work/output"
compare_with_planned "$work/output" pending required
