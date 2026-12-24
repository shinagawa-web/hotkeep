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
EOF

docker run --rm --init --network none --user 65534:65534 \
  --read-only --tmpfs /tmp:exec --volume "$root:/hotkeep:ro" --workdir /hotkeep \
  --env CARGO_TARGET_DIR=/tmp/target --env SERVER_BIN=/usr/local/bin/valkey-server \
  hotkeep-tests timeout -k 5 120 \
  cargo test --locked --package pending --tests --no-fail-fast 2>&1 | tee "$output"

if ! grep -q '^test result: ok' "$output" || grep -q '^test result: .* 0 passed' "$output"; then
  echo "no test ran" >&2
  exit 1
fi
