#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"
. "$root/tests/clients/common.sh"

server=hotkeep-clusters-$$
trap 'docker rm -f "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
failed=0
grep -v '^#' "$root/tests/clients/known-failures.txt" | grep . >"$work/known" || true
touch "$work/failed-on-hotkeep"

start_servers() {
  local image=$valkey command=(valkey-server --save "") volumes=()
  docker rm -f "$server" >/dev/null 2>&1 || true
  if [ "$1" = hotkeep ]; then
    image=hotkeep-tests command=(/server/debug/hotkeep) volumes=(--volume "$work/server:/server:ro")
  fi
  docker run --detach --init --name "$server" --network none "${volumes[@]}" \
    --volume "$work/clients:/clients:ro" --entrypoint bash "$image" /clients/servers.sh "${command[@]}" >/dev/null
  docker run --rm --network "container:$server" --entrypoint timeout "$valkey" 60 bash -c '
    for port in 6379 {7001..7006}; do
      until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
    done
    valkey-cli --cluster create 127.0.0.1:{7001..7006} --cluster-replicas 1 --cluster-yes
    for port in {7001..7006}; do
      until valkey-cli -p $port cluster info | grep -q cluster_state:ok; do sleep 0.1; done
      until valkey-cli -p $port info replication | grep -qE "role:master|master_link_status:up"; do sleep 0.1; done
    done'
}

# Every check prints its name and "ok" or the problem. Valkey shows that the check itself is right.
try() {
  local client=$1 directory=$2 kind output
  shift 2
  for kind in valkey hotkeep; do
    output=$work/results/$client.$kind
    if ! start_servers "$kind" >"$work/cluster" 2>&1; then
      { echo "The cluster of $kind did not start:"; tail -n 30 "$work/cluster"; docker logs "$server" 2>&1 | tail -n 30; } | report
      failed=1
      continue
    fi
    in_client "$directory" --network "container:$server" "$@" >"$output" 2>"$work/errors" || echo "end	failed" >>"$output"
    { echo "$client on $kind:"; echo; sed 's/^/    /' "$output"; echo; } | report
    grep -v '	ok$' "$output" | cut -f 1 >"$work/failed" || true
    if [ "$kind" = hotkeep ]; then
      cat "$work/failed" >>"$work/failed-on-hotkeep"
      grep -vxFf "$work/known" "$work/failed" >"$work/unknown" || true
      mv "$work/unknown" "$work/failed"
    fi
    if [ -s "$work/failed" ] || ! grep -q '^done	ok$' "$output"; then
      { echo "This must not fail:"; sed 's/^/    /' "$work/failed"; echo; } | report
      failed=1
      tail -n 20 "$work/errors"
      docker logs "$server" 2>&1 | tail -n 30
    fi
  done
}

build_image </dev/null
build_server

in_client redis-py "$python" pip install --quiet --no-cache-dir --target packages redis==8.2.1
in_client node "$node" npm install --no-audit --no-fund --ignore-scripts
in_client go-redis "$go" sh -c 'go mod init client && go get github.com/redis/go-redis/v9@v9.24.1 && go build -o cluster/client ./cluster'
in_client java "$maven" mvn --quiet -Dmaven.repo.local=/tmp/maven compile dependency:copy-dependencies

try redis-py redis-py --env PYTHONPATH=packages "$python" timeout 200 python cluster.py
try ioredis node "$node" timeout 200 node cluster.mjs
try go-redis go-redis "$go" timeout 200 cluster/client
try jedis java --entrypoint timeout "$maven" 200 java -cp 'target/classes:target/dependency/*' JedisClusterChecks
try lettuce java --entrypoint timeout "$maven" 200 java -cp 'target/classes:target/dependency/*' LettuceClusterChecks

while read -r name; do
  grep -qxF "$name" "$work/failed-on-hotkeep" ||
    echo "This passes now, take it out of known-failures.txt: $name" | report
done <"$work/known"
exit "$failed"
