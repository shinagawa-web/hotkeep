#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"
. "$root/tests/clients/common.sh"

server=hotkeep-libraries-$$
trap 'docker rm -f "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
failed=0

start_server() {
  local image=$valkey command=(valkey-server --save "") volumes=()
  docker rm -f "$server" >/dev/null 2>&1 || true
  if [ "$1" = hotkeep ]; then
    image=hotkeep-tests command=(/server/debug/hotkeep) volumes=(--volume "$work/server:/server:ro")
  fi
  docker run --detach --init --name "$server" --network none "${volumes[@]}" "$image" "${command[@]}" --port 6379 >/dev/null
  docker run --rm --network "container:$server" --entrypoint timeout "$valkey" 20 bash -c \
    'until valkey-cli ping >/dev/null 2>&1; do sleep 0.1; done'
}

# Every check prints its name and "ok" or the problem. Valkey shows that the check itself is right.
try() {
  local library=$1 directory=$2 kind output
  shift 2
  for kind in valkey hotkeep; do
    output=$work/results/$library.$kind
    start_server "$kind"
    in_client "libraries/$directory" --network "container:$server" "$@" >"$output" 2>"$work/errors" || echo "end	failed" >>"$output"
    { echo "$library on $kind:"; echo; sed 's/^/    /' "$output"; echo; } | report
    if grep -qv '	ok$' "$output" || ! grep -q '^done	ok$' "$output"; then
      failed=1
      tail -n 30 "$work/errors"
      docker logs "$server" 2>&1 | tail -n 30
    fi
  done
}

build_image </dev/null
build_server

in_client libraries/node "$node" npm install --no-audit --no-fund --ignore-scripts
in_client libraries/python "$python" pip install --quiet --no-cache-dir --target packages redis==8.2.1 celery==5.7.0 rq==3.1.0
in_client libraries/ruby --env GEM_HOME=/clients/libraries/ruby/gems "$ruby" gem install --no-document sidekiq:8.1.8
in_client libraries/go "$go" sh -c 'go mod init client && go get github.com/hibiken/asynq@v0.26.0 && go build -o client .'

try bullmq node "$node" timeout 200 node bullmq.mjs
try node-others node "$node" timeout 100 node others.mjs
try celery python --env PYTHONPATH=packages "$python" timeout 200 python use_celery.py
try python-others python --env PYTHONPATH=packages "$python" timeout 200 python others.py
try sidekiq ruby --env GEM_HOME=/clients/libraries/ruby/gems --env PATH=/clients/libraries/ruby/gems/bin:/usr/local/bin:/usr/bin:/bin \
  "$ruby" timeout 200 ruby use_sidekiq.rb
try asynq go "$go" timeout 200 ./client
exit "$failed"
