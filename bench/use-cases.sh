#!/usr/bin/env bash
set -euo pipefail

usage="usage: bench/use-cases.sh full|short <hotkeep binary> <label> <base binary> <base label> [case ...]"

all_cases="cache-64 cache-1k cache-16k session limits-counter limits-lock limits-script"
servers=(hotkeep hotkeep-base valkey redis memcached)

# Every case is defined here and in all_cases. Its name up to the first dash names its group.
#   title    what the tables say about it
#   keys     number of keys loaded, a multiple of the connections
#   prepare  commands sent to the server before anything else
#   load     options of memtier that load the data, load_again: a second pass
#   mix      options of memtier for the measured part
#   checks   pairs of a command and a pattern for its reply, sent after the measured part
#   reply    the type of command in the results of memtier and the bytes of each of its replies
#   grows    yes if the measured part adds keys
#   memcached  yes if Memcached can run it
define_case() {
  prepare=() load_again=() checks=() reply="" grows=no memcached=no
  case "$1" in
    cache-64) cache_case 64 1000000 71 ;;
    cache-1k) cache_case 1024 500000 1033 ;;
    cache-16k) cache_case 16384 50000 16394 ;;
    session)
      title="Session: hashes with 10 fields of 32 B, 8 HGETALL to 1 HSET of one field and 1 EXPIRE, Zipf keys"
      keys=200000
      load=(-d 32 --command "HSET __key__$(printf ' f%d __data__' {0..9})" --command-key-pattern P)
      load_again=(--command "EXPIRE __key__ 7200" --command-key-pattern P)
      mix=(-d 32 --command "HGETALL __key__" --command-ratio 8 --command-key-pattern Z
        --command "HSET __key__ f3 __data__" --command-key-pattern Z
        --command "EXPIRE __key__ 7200" --command-key-pattern Z)
      checks=("HLEN key:1" ":10" "HGET key:1 f3" "x{32}" "TTL key:1" ":7[012][0-9]{2}")
      reply="Hgetalls 475" ;;
    limits-counter)
      title="Limits: 1 INCR to 1 EXPIRE of the same key, Zipf keys"
      keys=500000
      load=(--command "INCR __key__" --command-key-pattern P)
      load_again=(--command "EXPIRE __key__ 7200" --command-key-pattern P)
      mix=(--transaction --command "INCR __key__" --command-key-pattern Z
        --command "EXPIRE __key__ 7200" --command-key-pattern Z)
      checks=("INCR check" ":1" "INCR check" ":2" "EXPIRE check 60" ":1" "TTL check" ":(60|59)") ;;
    limits-lock)
      title="Limits: SET NX PX with 1 second, Zipf keys, so some are set and some refused"
      keys=500000 grows=yes
      load=(--command "SET held:__key__ x NX PX 7200000" --command-key-pattern P)
      mix=(--command "SET __key__ x NX PX 1000" --command-key-pattern Z)
      checks=("SET check x NX PX 60000" "OK" "SET check x NX PX 60000" "nil" "TTL check" ":(60|59)") ;;
    limits-script)
      local script="local n = redis.call('INCR', KEYS[1]) if n == 1 then redis.call('PEXPIRE', KEYS[1], ARGV[1]) end return n" sha
      sha=$(printf %s "$script" | sha1sum | cut -d' ' -f1)
      title="Limits: EVALSHA of a script that counts and sets an expiry of 1 second on the first count, Zipf keys"
      keys=500000 grows=yes
      prepare=("SCRIPT LOAD \"$script\"" "$sha")
      load=(--command "EVALSHA $sha 1 held:__key__ 7200000" --command-key-pattern P)
      mix=(--command "EVALSHA $sha 1 __key__ 1000" --command-key-pattern Z)
      checks=("EVALSHA $sha 1 check 60000" ":1" "EVALSHA $sha 1 check 60000" ":2" "TTL check" ":(60|59)") ;;
    *) return 1 ;;
  esac
}

cache_case() {
  title="Cache: values of $1 B, 9 GET to 1 SET with an expiry, Zipf keys"
  keys=$2 memcached=yes reply="Gets $3"
  load=(-d "$1" --expiry-range 7200-9000 --ratio 1:0 --key-pattern P:P)
  mix=(-d "$1" --expiry-range 7200-9000 --ratio 1:9 --key-pattern Z:Z)
  checks=("GET key:1" "x{$1}" "TTL key:1" ":[78][0-9]{3}")
}

fail() { echo "$*" >&2; exit 2; }

[ $# -ge 5 ] || fail "$usage"
mode=$1 binary=$2 label=$3 base_binary=$4 base_label=$5
shift 5
case "$mode" in
  full) rounds=3 seconds=5 smaller=1 ;;
  short) rounds=1 seconds=2 smaller=10 ;;
  *) fail "$usage" ;;
esac
[ "$(uname -s)" = Linux ] || fail "this needs Linux"
for tool in docker python3 lscpu; do
  command -v "$tool" > /dev/null || fail "this needs $tool"
done
for file in "$binary" "$base_binary"; do
  [ -x "$file" ] || fail "no such program: $file"
done
binary=$(realpath "$binary")
base_binary=$(realpath "$base_binary")

# A name of a group stands for all of its cases.
cases=()
[ $# -gt 0 ] || set -- all
for wanted in "$@"; do
  found=no
  for name in $all_cases; do
    case "$wanted" in "$name" | "${name%%-*}" | all) ;; *) continue ;; esac
    found=yes
    [[ " ${cases[*]} " = *" $name "* ]] || cases+=("$name")
  done
  [ "$found" = yes ] || fail "no such case: $wanted, there are: $all_cases"
done

docker info > /dev/null 2>&1 || fail "docker info fails: is the Docker daemon running, and may this user use it?"
cd "$(dirname "$0")/.."

# The images are the ones of measure.sh.
image() { sed -n "s/^$1=\(.*@sha256:[0-9a-f]\{64\}\)$/\1/p" bench/measure.sh; }
redis_image=$(image redis) valkey_image=$(image valkey) memcached_image=$(image memcached) memtier_image=$(image memtier)
for name in "$redis_image" "$valkey_image" "$memcached_image" "$memtier_image"; do
  [ -n "$name" ] || fail "bench/measure.sh does not name all images"
  docker image inspect "$name" > /dev/null 2>&1 || docker pull -q "$name" >&2
done

port=16399
threads=2
clients=25
warmup=1
started_at=$SECONDS
prefix=hotkeep-use-cases-$$
remove_containers() { docker rm -f -v "$prefix-server" "$prefix-load" > /dev/null 2>&1 || true; }
trap remove_containers EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# The server gets one core. The load gets two that are not its siblings, if the machine has them.
mapfile -t cores < <(python3 bench/use_cases.py cores)
[ "${#cores[@]}" -ge 4 ] || fail "this needs 4 cores"
server_core=${cores[0]}
load_cores=${cores[2]},${cores[3]}

results=bench/results/use-cases-$(date -u +%Y%m%dT%H%M%SZ)-$mode
mkdir -p "$results"
cat > "$results/environment" << END
mode=$mode
date=$(date -u +%Y-%m-%dT%H:%M:%SZ)
hotkeep=$label
hotkeep_base=$base_label
valkey_image=$valkey_image
redis_image=$redis_image
memcached_image=$memcached_image
memtier_image=$memtier_image
processor=$(lscpu | sed -n 's/^Model name: *//p' | paste -sd,)
kernel=$(uname -srm)
memory_kb=$(awk '/^MemTotal/ { print $2 }' /proc/meminfo)
server_core=$server_core
load_cores=$load_cores
connections=$((threads * clients)) in $threads threads
rounds=$rounds
seconds=$seconds
servers=${servers[*]}
cases=${cases[*]}
END

note() { echo "$1=$2" >> "$run.info"; }
in_use() { (: < "/dev/tcp/127.0.0.1/$port") 2> /dev/null; }
cpu_ticks() { awk '{ sub(/.*\) /, ""); print $12 + $13 }' "/proc/$1/stat" 2> /dev/null || echo 0; }
allowed_cores() { awk '/^Cpus_allowed_list/ { print $2 }' "/proc/$1/status" 2> /dev/null || true; }
# The biggest process, as the first one of a container may only start the server.
server_pid_of() { docker top "$prefix-server" -eo pid,rss 2> /dev/null | awk 'NR > 1 && $2 > most { most = $2; pid = $1 } END { print pid + 0 }' || true; }
pid_of() { docker inspect -f '{{.State.Pid}}' "$1" 2> /dev/null || echo 0; }
ask() { python3 bench/use_cases.py ask "$protocol" "$port" "$@"; }

start_server() {
  local options=(-d --name "$prefix-server" --network host --cpuset-cpus "$server_core")
  local listen=(--bind 127.0.0.1 --port "$port" --save '' --appendonly no)
  case "$1" in
    hotkeep) docker run "${options[@]}" -v "$binary:/hotkeep:ro" --entrypoint /hotkeep "$redis_image" --port "$port" ;;
    hotkeep-base) docker run "${options[@]}" -v "$base_binary:/hotkeep:ro" --entrypoint /hotkeep "$redis_image" --port "$port" ;;
    valkey) docker run "${options[@]}" "$valkey_image" valkey-server "${listen[@]}" ;;
    redis) docker run "${options[@]}" "$redis_image" redis-server "${listen[@]}" ;;
    memcached) docker run "${options[@]}" "$memcached_image" memcached -l 127.0.0.1 -p "$port" -m 4096 -c 200 -t 1 ;;
  esac > /dev/null
}

run_load() {
  local part=$1
  shift
  docker run -d --name "$prefix-load" --network host --cpuset-cpus "$load_cores" --user "$(id -u):$(id -g)" \
    -v "$PWD/$results:/results" "$memtier_image" -h 127.0.0.1 -p "$port" -P "$protocol" --hide-histogram \
    -t "$threads" -c "$clients" --distinct-client-seed --request-timeout 10 --key-prefix key: --key-minimum 1 \
    --key-maximum "$keys" --json-out-file "/results/${run#"$results"/}.$part.json" "$@" > /dev/null
  if [ "$part" = measured ]; then
    note load_allowed "$(allowed_cores "$(pid_of "$prefix-load")")"
    note server_allowed "$(allowed_cores "$server_pid")"
  fi
  note "${part}_exit" "$(docker wait "$prefix-load")"
  docker logs "$prefix-load" > "$run.$part.txt" 2>&1
  docker rm -v "$prefix-load" > /dev/null
}

measure() {
  local case=$1 name=$2 round=$3 protocol=redis server_pid before after
  run=$results/$case-$name-$round
  printf '%s\n' "case=$case" "server=$name" "round=$round" "title=$title" "keys=$keys" "grows=$grows" "reply=$reply" \
    > "$run.info"
  [ "$name" != memcached ] || protocol=memcache_text
  echo "$(date -u +%H:%M:%S) $case, round $round, $name" >&2
  ! in_use || fail "port $port is in use"
  start_server "$name" || true
  for _ in $(seq 100); do ! in_use || break; sleep 0.1; done
  server_pid=$(server_pid_of)
  case "$name" in
    valkey | redis) note settings "$(ask "CONFIG GET save" "save *" "CONFIG GET appendonly" "appendonly no")" ;;
  esac
  note prepared "$(ask "${prepare[@]}")"
  # An older version may not know a command yet. This is no error, there is nothing to measure.
  if [ "$name" = hotkeep-base ] && grep -q '^prepared=.*unknown command' "$run.info"; then
    note unsupported yes
    remove_containers
    return
  fi
  # Each connection has its own part of the keys. With allkeys and --command it would go through that part many times.
  run_load load -n "$((keys / (threads * clients)))" --pipeline 50 "${load[@]}"
  [ "${#load_again[@]}" = 0 ] || run_load load_again -n "$((keys / (threads * clients)))" --pipeline 50 "${load_again[@]}"
  note memory_kb "$(awk '/^VmRSS/ { print $2 }' "/proc/$server_pid/status" 2> /dev/null || echo 0)"
  note keys_before "$(ask count)"
  run_load warmup --test-time "$warmup" "${mix[@]}"
  before=$(cpu_ticks "$server_pid")
  run_load measured --test-time "$seconds" "${mix[@]}"
  after=$(cpu_ticks "$server_pid")
  note cpu_ms "$(((after - before) * 1000 / $(getconf CLK_TCK)))"
  note keys_after "$(ask count)"
  note checked "$(ask "${checks[@]}")"
  note server_running "$(docker inspect -f '{{.State.Running}}' "$prefix-server" 2> /dev/null || echo false)"
  docker logs "$prefix-server" > "$run.server.txt" 2>&1 || true
  remove_containers
  python3 bench/use_cases.py run "$results" "$run" >&2
}

# One server runs at a time, each run with a new one. Each round starts with a different server.
number=0
for case in "${cases[@]}"; do
  define_case "$case" || fail "no such case: $case"
  keys=$((keys / smaller))
  for round in $(seq "$rounds"); do
    for step in "${!servers[@]}"; do
      name=${servers[$(((step + round + number) % ${#servers[@]}))]}
      [ "$name" != memcached ] || [ "$memcached" = yes ] || continue
      measure "$case" "$name" "$round"
    done
  done
  number=$((number + 1))
done

echo "total_seconds=$((SECONDS - started_at))" >> "$results/environment"
echo "raw results: $results" >&2
status=0
python3 bench/use_cases.py tables "$results" > "$results/tables.md" || status=1
cat "$results/tables.md"
exit "$status"
