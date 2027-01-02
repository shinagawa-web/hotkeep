#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"
. "$root/tests/clients/common.sh"

server=hotkeep-move-$$
trap 'docker rm -f "$server-hotkeep" "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

build_image </dev/null
build_server

docker run --detach --name "$server" --network none "$valkey" \
  valkey-server --port 6379 --save "" --requirepass password --repl-diskless-sync-delay 0 >/dev/null
docker run --detach --name "$server-hotkeep" --network "container:$server" --env PASSWORD=password \
  --volume "$work/server:/server:ro" hotkeep-tests /server/debug/hotkeep --port 6380 >/dev/null
docker run --rm --network "container:$server" hotkeep-tests timeout 20 bash -c '
  for port in 6379 6380; do
    until (: </dev/tcp/127.0.0.1/$port) 2>/dev/null; do sleep 0.1; done
  done'

docker run --rm --init --network "container:$server" --volume "$root/tests/move:/move:ro" \
  "$python" timeout -k 5 60 python /move/move.py 6379 6380 password | report || {
  docker logs "$server-hotkeep" 2>&1 | tail -n 30
  exit 1
}
