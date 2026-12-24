#!/usr/bin/env bash
set -euo pipefail

valkey=valkey/valkey:9.2.2@sha256:4f4df4329a2987d49cc51196136f523cbba2f8bd331cca23a7d85ca058e2d28d
rust=rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819
root=$(cd "$(dirname "$0")/.." && pwd)
output=$(mktemp)
trap 'rm -f "$output"' EXIT

timeout -k 5 300 docker build --quiet --tag hotkeep-tests - <<EOF
FROM $rust
COPY --from=$valkey /usr/local/bin/valkey-server /usr/local/bin/
COPY --chmod=755 <<'WRAPPER' /usr/local/bin/valkey-for-tests
#!/bin/sh
exec valkey-server "\$@" --bind 127.0.0.1 --save "" --client-output-buffer-limit normal 64mb 0 0
WRAPPER
EOF

docker run --rm --init --network none --user 65534:65534 \
  --memory 1g --memory-swap 1g \
  --read-only --tmpfs /tmp:exec --volume "$root:/hotkeep:ro" --workdir /hotkeep \
  --env CARGO_TARGET_DIR=/tmp/target --env SERVER_BIN=/usr/local/bin/valkey-for-tests \
  hotkeep-tests timeout -k 5 120 \
  sh -c 'exec cargo test --locked --package pending --tests --no-fail-fast 2>&1' | tee "$output"

planned=$(
  shopt -s nullglob
  for file in "$root"/tests/pending/tests/*.planned; do
    echo "$(basename "$file" .planned) $(cat "$file")"
  done | sort
)
passed=$(
  awk '/^ *Running tests\// { file = $2; sub(/^tests\//, "", file); sub(/\.rs$/, "", file) }
    /^test result:/ { print file, $4 ? $4 : "none" }' "$output" | sort
)
if [ -z "$passed" ] || [ "$planned" != "$passed" ]; then
  printf 'planned tests:\n%s\npassed tests:\n%s\n' "$planned" "$passed" >&2
  exit 1
fi
