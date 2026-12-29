#!/usr/bin/env bash
# Runs the files of counts.txt from the copy of Valkey on a new server: run-files.sh VALKEY SERVER OUTPUT
set -euo pipefail
export valkey=$1 server=$2 output=$3

# The suite wants to see a server here, but uses the one that already runs.
ln -s "$server" "$valkey/src/valkey-server"

run_file() {
  local file=$1 port=$2 pid
  mkdir "$output/$file.data"
  cd "$output/$file.data"
  "$server" --port "$port" --enable-debug-command yes >"$output/$file.server" 2>&1 &
  pid=$!
  for _ in {1..100}; do
    (: <"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
    sleep 0.1
  done
  cd "$valkey"
  timeout -k 5 200 tclsh tests/test_helper.tcl --host 127.0.0.1 --port "$port" --single "unit/type/$file" \
    --durable --ignore-encoding --dont-clean --dont-pre-clean --baseport "$((port + 2000))" --portcount 90 \
    >"$output/$file" 2>&1 || true
  kill -9 "$pid"
}
export -f run_file

# The slowest files come first in counts.txt, so that they do not run alone at the end.
port=7000
while read -r file _; do
  echo "$file $((port += 100))"
done <"$(dirname "$0")/counts.txt" | xargs -P "$(nproc)" -L 1 bash -c 'run_file "$@"' bash
