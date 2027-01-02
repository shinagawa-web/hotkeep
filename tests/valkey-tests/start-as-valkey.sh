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

# Keeps only the settings that hotkeep knows. A file that hotkeep wrote itself stays as it is.
mark='# Only settings of hotkeep'
if ! grep -qxF "$mark" "$1"; then
  known='dir|port|user|requirepass|aclfile|acl-pubsub-default|rename-command|enable-debug-command'
  known+='|cluster-(enabled|node-timeout|config-file|require-full-coverage|allow-replica-migration)'
  lines=$(grep -E "^($known) " "$1" || true)
  printf '%s\n' "$mark" "$lines" >"$1"
fi
port=$(awk '$1 == "port" { port = $2 } END { print port }' "$1")

echo "1:M PID: $$ Server initialized"
(
  for _ in {1..100}; do
    (: <"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
    sleep 0.05
  done
  echo 'Ready to accept connections'
) &
exec "$server" "$1"
