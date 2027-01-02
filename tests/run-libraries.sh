#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/common.sh"
. "$root/tests/clients/common.sh"

server=hotkeep-libraries-$$
trap 'docker rm -f "$server" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
known=$root/tests/clients/libraries/known-failures.txt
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
      if [ "$kind" = hotkeep ] && grep -qxF "$library" "$known"; then
        echo "This is known, see known-failures.txt." | report
        continue
      fi
      failed=1
      tail -n 30 "$work/errors"
      docker logs "$server" 2>&1 | tail -n 30
    elif [ "$kind" = hotkeep ] && grep -qxF "$library" "$known"; then
      echo "This passes now, take it out of known-failures.txt: $library" | report
    fi
  done
}

build_image </dev/null
build_server

# With names of languages as arguments only their libraries are used.
[ $# -gt 0 ] || set -- node python ruby go
for language in "$@"; do
  case $language in
    node)
      in_client libraries/node "$node" npm install --no-audit --no-fund --ignore-scripts
      try bullmq node "$node" timeout 90 node bullmq.mjs
      try node-others node "$node" timeout 60 node others.mjs
      try node-cache node "$node" timeout 60 node cache.mjs
      ;;
    python)
      in_client libraries/python "$python" pip install --quiet --no-cache-dir --target packages \
        redis==8.2.1 valkey==6.1.1 'celery[redis]==5.7.0' rq==3.1.0
      try celery python --env PYTHONPATH=packages "$python" timeout 90 python use_celery.py
      try rq python --env PYTHONPATH=packages "$python" timeout 60 python use_rq.py
      try locks python --env PYTHONPATH=packages "$python" timeout 60 python use_locks.py
      try python-cache python --env PYTHONPATH=packages "$python" timeout 60 python use_cache.py
      ;;
    ruby)
      gems=/clients/libraries/ruby/gems
      in_client libraries/ruby --env GEM_HOME=$gems "$ruby" gem install --no-document sidekiq:8.1.8
      try sidekiq ruby --env GEM_HOME=$gems --env PATH=$gems/bin:/usr/local/bin:/usr/bin:/bin \
        "$ruby" timeout 90 ruby use_sidekiq.rb
      ;;
    go)
      in_client libraries/go "$go" sh -c \
        'go mod init client && go get github.com/hibiken/asynq@v0.26.0 && go build -o client .'
      try asynq go "$go" timeout 60 ./client
      in_client libraries/go-cache "$go" sh -c \
        'go mod init client && go get github.com/redis/rueidis@v1.0.60 && go build -o client .'
      try go-cache go-cache "$go" timeout 60 ./client
      ;;
  esac
done
exit "$failed"
