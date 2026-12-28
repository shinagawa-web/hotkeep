#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"

python=python:3.13-slim@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f
node=node:24-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202
ruby=ruby:3.4@sha256:91a3d72825fc895c2dc4a3216a5c354e67a6989ae1d009229bb6904d25ac9bf0
composer=composer:2@sha256:e9b7acaf51666397cca0df2e570b7e1bf01a3bb8154737244025b6e215baaa0e
php=php:8.4-cli@sha256:d651ca5519da2540f5c7c90488f6e6296a8a768abe6d379a6f53b73d5c413b89
go=golang:1.27.3-bookworm@sha256:dc0963f32053e4bc451d24d87e3892d42d01021b61f093e98eb95c0352bb84b0
maven=maven:3-eclipse-temurin-21@sha256:f730a52ec8fe6a7d1de467e7e06f5dc002691ef6c631ef6b7fb166f56b6e1ba2
valkey=$(sed -n 's/^valkey=//p' "$root/tests/run-on-valkey.sh")

server=hotkeep-clients-$$
trap 'docker rm -f "$server-password" "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
clients=()
results=$work/results
mkdir "$results"
cp -r "$root/tests/clients" "$work/clients"
python3 "$root/tests/clients/compare.py" commands >"$work/clients/commands.txt"

in_client() {
  local directory=$1
  shift
  docker run --rm --init --user "$(id -u):$(id -g)" --env HOME=/tmp \
    --volume "$work/clients:/clients" --workdir "/clients/$directory" "$@"
}

start_servers() {
  local first=(--network none) second=(--network "container:$server") command=(valkey-server --save "" --port)
  local image=$valkey login=(--requirepass password)
  docker rm -f "$server-password" "$server" >/dev/null 2>&1 || true
  if [ "$1" = hotkeep ]; then
    image=hotkeep-tests command=(/server/debug/hotkeep --port) login=()
    first+=(--volume "$work/server:/server:ro")
    second+=(--volume "$work/server:/server:ro" --env PASSWORD=password)
  fi
  docker run --detach --name "$server" "${first[@]}" "$image" "${command[@]}" 6379 >/dev/null
  docker run --detach --name "$server-password" "${second[@]}" "$image" "${command[@]}" 6380 "${login[@]}" >/dev/null
  docker run --rm --network "container:$server" hotkeep-tests timeout 20 bash -c '
    for port in 6379 6380; do
      until (: </dev/tcp/127.0.0.1/$port) 2>/dev/null; do sleep 0.1; done
    done'
}

# Both servers use the same ports, each in its own network, so that the replies do not differ by port.
compare() {
  local client=$1 directory=$2 kind
  shift 2
  clients+=("$client")
  for kind in valkey hotkeep; do
    start_servers "$kind"
    in_client "$directory" --network "container:$server" "$@" password \
      >"$results/$client.$kind" 2>"$work/errors" || { echo "$client on $kind:"; tail -n 20 "$work/errors"; } >&2
  done
}

list_commands() {
  local kind
  for kind in valkey hotkeep; do
    start_servers "$kind"
    docker run --rm --network "container:$server" "$valkey" valkey-cli --json COMMAND >"$results/commands.$kind"
  done
}

build_image </dev/null
build_server
list_commands
docker build --quiet --tag hotkeep-phpredis - <<EOF
FROM $php
RUN pecl install redis-6.4.0 </dev/null && docker-php-ext-enable redis
EOF

in_client redis-py "$python" pip install --quiet --no-cache-dir --target packages redis==8.2.1
in_client node "$node" npm install --no-audit --no-fund --ignore-scripts
in_client redis-rb --env GEM_HOME=/clients/redis-rb/gems "$ruby" gem install --no-document redis:6.1.1
in_client php "$composer" composer require --quiet predis/predis:3.8.2
in_client go-redis "$go" sh -c 'go mod init client && go get github.com/redis/go-redis/v9@v9.24.1 && go build -o client .'
in_client redis-rs --env CARGO_HOME=/tmp/cargo "$rust" cargo build --quiet
in_client java "$maven" mvn --quiet -Dmaven.repo.local=/tmp/maven compile dependency:copy-dependencies

compare redis-py redis-py --env PYTHONPATH=packages "$python" python client.py
compare ioredis node "$node" node ioredis.mjs
compare node-redis node "$node" node node-redis.mjs
compare redis-rb redis-rb --env GEM_HOME=/clients/redis-rb/gems "$ruby" ruby client.rb
compare predis php hotkeep-phpredis php predis.php
compare phpredis php hotkeep-phpredis php phpredis.php
compare go-redis go-redis "$go" ./client
compare redis-rs redis-rs "$rust" target/debug/client
compare jedis java "$maven" java -cp 'target/classes:target/dependency/*' JedisClient
compare lettuce java "$maven" java -cp 'target/classes:target/dependency/*' LettuceClient

python3 "$root/tests/clients/compare.py" report "$results" "${clients[@]}" | report
