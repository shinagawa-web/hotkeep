#!/usr/bin/env bash
# Runs the files of counts.txt from the copy of Valkey on a new server: run-files.sh VALKEY SERVER OUTPUT
set -euo pipefail
export valkey=$1 server=$2 output=$3 left_out=$(realpath "$(dirname "$0")/left-out.txt")

# The suite wants to see a server here. Only the files that start servers of their own run it.
ln -s "$(realpath "$(dirname "$0")/start-as-valkey.sh")" "$valkey/src/valkey-server"

run_suite() {
  local file=$1
  shift
  cd "$valkey"
  timeout -k 5 200 tclsh tests/test_helper.tcl --single "unit/$file" "$@" \
    --durable --ignore-encoding --dont-clean --dont-pre-clean --skipfile "$output/$file.skip" --portcount 90 \
    >"$output/$file" 2>&1 || true
}

run_file() {
  local file=$1 port=$2 addresses=(127.0.0.1) pid
  mkdir -p "$output/$file.data"
  cd "$output/$file.data"
  # The names of this file under the reasons that start with "Not run: ".
  awk -v file="$file: " '/^# / { skip = /^# Not run: / } skip && index($0, file) == 1 { print substr($0, length(file) + 1) }' \
    "$left_out" >"$output/$file.skip"
  case $file in
    cluster/* | pubsubshard | acl | acl-v2)
      run_suite "$file" --clients 1 --baseport "$port"
      return
      ;;
  esac
  # Some tests connect to ::1, and the suite leaves them out on a machine without IPv6.
  if grep -q '^0*1 ' /proc/net/if_inet6 2>/dev/null; then
    addresses+=(::1)
  fi
  # The tests expect the policy that Valkey starts with.
  "$server" --port "$port" --bind "${addresses[@]}" --enable-debug-command yes --maxmemory-policy noeviction >"$output/$file.server" 2>&1 &
  pid=$!
  for _ in {1..100}; do
    (: <"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
    sleep 0.1
  done
  run_suite "$file" --host 127.0.0.1 --port "$port" --baseport "$((port + 5))"
  kill -9 "$pid"
}
export -f run_file run_suite

# The slowest files come first in counts.txt, so that they do not run alone at the end.
port=7000
while read -r file _; do
  echo "$file $((port += 100))"
done <"$(dirname "$0")/counts.txt" | xargs -P "$(nproc)" -L 1 bash -c 'run_file "$@"' bash
