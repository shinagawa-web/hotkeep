#!/usr/bin/env bash
# Starts hotkeep where the suite wants to start valkey-server: start-as-valkey.sh CONFIG_FILE
# Gives hotkeep the settings that it knows and writes the lines that the suite waits for in the log.
set -euo pipefail

if [ "$1" = --version ]; then
  echo 'Valkey server v=9.2.2 sha=00000000:0 malloc=jemalloc-5.3.0 bits=64 build=0'
  exit
fi

# A start that has to fail, with its settings in the command line.
if [[ $1 == --* ]]; then
  exec "$server" --port 6379 "$@"
fi

arguments=()
while read -r name value; do
  case $name in
    dir) dir=$value ;;
    requirepass) export PASSWORD=$value ;;
    aclfile | acl-pubsub-default) arguments+=("--$name" "$value") ;;
    user | rename-command)
      read -ra words <<<"$value"
      arguments+=("--$name" "${words[@]}")
      ;;
    port) port=$value ;;&
    port | enable-debug-command | cluster-enabled | cluster-node-timeout | cluster-config-file | \
      cluster-require-full-coverage | cluster-allow-replica-migration)
      arguments+=("--$name" "$value")
      ;;
  esac
done <"$1"
cd "$dir"

echo "1:M PID: $$ Server initialized"
(
  for _ in {1..100}; do
    (: <"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
    sleep 0.05
  done
  echo 'Ready to accept connections'
) &
exec "$server" "${arguments[@]}"
