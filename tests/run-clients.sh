#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"
. "$root/tests/clients/common.sh"

server=hotkeep-clients-$$
trap 'docker rm -f "$server-password" "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
clients=()
results=$work/results
python3 "$root/tests/clients/compare.py" commands >"$work/clients/commands.txt"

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
in_client php "$composer" composer require --quiet predis/predis:3.9.0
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
