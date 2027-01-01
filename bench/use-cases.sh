#!/usr/bin/env bash
set -euo pipefail

usage="usage: bench/use-cases.sh full|short <hotkeep binary> <label> <base binary> <base label> [case ...]"

all_cases="cache-64 cache-1k cache-16k session limits-counter limits-lock limits-script limits-multi many-mget many-pipeline ranking hits-64-tenth hits-64-half hits-1k-tenth hits-1k-half hits-1k-change hits-1k-scan"
servers=(hotkeep hotkeep-base valkey redis memcached)
# Only for the cases of hits: these remove the keys that are used least often, the others those not used for longest.
hit_servers=("${servers[@]}" hotkeep-lfu valkey-lfu redis-lfu)

# Every case is defined here and in all_cases. Its name up to the first dash names its group.
#   title    what the tables say about it
#   keys     number of keys loaded, a multiple of the connections
#   stored   number of keys the server then has, if the loaded ones are members of a single key
#   prepare  commands sent to the server before anything else
#   load     options of memtier that load the data, load_again: a second pass
#   mix      options of memtier for the measured part
#   checks   pairs of a command and a pattern for its reply, sent after the measured part
#   reply    the type of command in the results of memtier and the bytes of each of its replies
#   grows    yes if the measured part adds keys
#   memcached  yes if Memcached can run it
# The cases of hits are measured in another way, see hits_case and measure_hits.
define_case() {
  prepare=() load_again=() checks=() reply="" grows=no memcached=no limit_mb="" stored=""
  local script sha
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
      limits_script
      title="Limits: EVALSHA of a script that counts and sets an expiry of 1 second on the first count, Zipf keys"
      keys=500000 grows=yes
      prepare=("SCRIPT LOAD \"$script\"" "$sha")
      load=(--command "EVALSHA $sha 1 held:__key__ 7200000" --command-key-pattern P)
      mix=(--command "EVALSHA $sha 1 __key__ 1000" --command-key-pattern Z)
      checks=("EVALSHA $sha 1 check 60000" ":1" "EVALSHA $sha 1 check 60000" ":2" "TTL check" ":(60|59)") ;;
    limits-multi)
      limits_script
      title="Limits: the same script in a transaction: MULTI, EVALSHA and EXEC, Zipf keys"
      keys=500000
      prepare=("SCRIPT LOAD \"$script\"" "$sha")
      load=(--command "EVALSHA $sha 1 __key__ 7200000" --command-key-pattern P)
      mix=(--transaction --command MULTI --command "EVALSHA $sha 1 __key__ 7200000" --command-key-pattern Z
        --command EXEC)
      checks=("GET key:1" "([2-9]|[0-9]{2,})" "TTL key:1" ":7[012][0-9]{2}") ;;
    many-mget)
      local places
      places=$(printf ' __key__%.0s' {1..10})
      title="Many keys at once: values of 64 B, 9 MGET of 10 keys to 1 MSET of 10 keys, Zipf keys"
      keys=1000000
      load=(-d 64 --ratio 1:0 --key-pattern P:P)
      mix=(-d 64 --command "MGET$places" --command-ratio 9 --command-key-pattern Z
        --command "MSET${places//__key__/__key__ __data__}" --command-key-pattern Z)
      checks=("GET key:1" "x{64}")
      reply="Mgets 715" ;;
    many-pipeline)
      cache_case 64 1000000 71
      title+=", 16 requests sent together"
      mix+=(--pipeline 16) ;;
    ranking)
      title="Ranking: a sorted set, 4 ZINCRBY of Zipf members to 1 ZREVRANGE of the first 10 with their scores"
      keys=200000 stored=1
      load=(--command "ZINCRBY board 1 __key__" --command-key-pattern P)
      mix=(--command "ZINCRBY board 1 __key__" --command-ratio 4 --command-key-pattern Z
        --command "ZREVRANGE board 0 9 WITHSCORES")
      checks=("ZCARD board" ":20000(0|)" "ZREVRANGE board 0 0" "key:[0-9]+") ;;
    hits-64-tenth) hits_case 64 1000000 50000 16 ;;
    hits-64-half) hits_case 64 1000000 50000 80 ;;
    hits-1k-tenth) hits_case 1024 300000 25000 32 ;;
    hits-1k-half) hits_case 1024 300000 25000 160 ;;
    hits-1k-change)
      hits_case 1024 300000 25000 32 change
      title+=". When the measured part starts, other keys become the popular ones" ;;
    hits-1k-scan)
      hits_case 1024 300000 25000 32 scan
      title+=". One request in four belongs to a job that reads every key once, its hits are not counted" ;;
    *) return 1 ;;
  esac
}

# Sets script and sha of the case that calls it.
limits_script() {
  script="local n = redis.call('INCR', KEYS[1]) if n == 1 then redis.call('PEXPIRE', KEYS[1], ARGV[1]) end return n"
  sha=$(printf %s "$script" | sha1sum | cut -d' ' -f1)
}

cache_case() {
  title="Cache: values of $1 B, 9 GET to 1 SET with an expiry, Zipf keys"
  keys=$2 memcached=yes reply="Gets $3"
  load=(-d "$1" --expiry-range 7200-9000 --ratio 1:0 --key-pattern P:P)
  mix=(-d "$1" --expiry-range 7200-9000 --ratio 1:9 --key-pattern Z:Z)
  checks=("GET key:1" "x{$1}" "TTL key:1" ":[78][0-9]{3}")
}

# The limits are about a tenth and a half of what all keys need.
#   size      bytes of each value
#   rate      GETs per second
#   limit_mb  memory limit that each server is given
#   pattern   plain, or what happens besides the Zipf keys: change or scan
# hits_seconds: how long loading, warming up and measuring take.
hits_case() {
  title="Cache with a memory limit of $4 MB: values of $1 B, Zipf keys, each miss is followed by a SET with an expiry"
  size=$1 keys=$2 rate=$3 limit_mb=$4 pattern=${5:-plain} memcached=yes
}

fail() { echo "$*" >&2; exit 2; }

[ $# -ge 5 ] || fail "$usage"
mode=$1 binary=$2 label=$3 base_binary=$4 base_label=$5
shift 5
case "$mode" in
  full) rounds=3 seconds=5 smaller=1 hits_seconds=(20 20 20) ;;
  short) rounds=1 seconds=2 smaller=10 hits_seconds=(20 2 2) ;;
  *) fail "$usage" ;;
esac
[ "$(uname -s)" = Linux ] || fail "this needs Linux"
for tool in docker python3 lscpu taskset; do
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

first_port=16399
port=$first_port
threads=2
clients=25
warmup=1
started_at=$SECONDS
prefix=hotkeep-use-cases-$$
container=$prefix-server
remove_containers() {
  docker rm -f -v "$prefix-server" "$prefix-load" "${hit_servers[@]/#/$prefix-server-}" > /dev/null 2>&1 || true
}
stop() {
  local clients
  clients=$(jobs -p)
  # shellcheck disable=SC2086
  [ -z "$clients" ] || kill $clients 2> /dev/null || true
  remove_containers
}
trap stop EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# The server gets one core. The load gets two that are not its siblings, if the machine has them.
mapfile -t cores < <(python3 bench/use_cases.py cores)
[ "${#cores[@]}" -ge 4 ] || fail "this needs 4 cores"
server_core=${cores[0]}
load_cores=${cores[2]},${cores[3]}
# Hits do not depend on the speed, so in those cases all servers and clients share all four.
hit_cores=${cores[0]},${cores[1]},${cores[2]},${cores[3]}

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
hit_cores=$hit_cores
connections=$((threads * clients)) in $threads threads
rounds=$rounds
seconds=$seconds
servers=${servers[*]}
hit_servers=${hit_servers[*]}
cases=${cases[*]}
END

note() { echo "$1=$2" >> "$run.info"; }
in_use() { (: < "/dev/tcp/127.0.0.1/$port") 2> /dev/null; }
cpu_ticks() { awk '{ sub(/.*\) /, ""); print $12 + $13 }' "/proc/$1/stat" 2> /dev/null || echo 0; }
allowed_cores() { awk '/^Cpus_allowed_list/ { print $2 }' "/proc/$1/status" 2> /dev/null || true; }
# The biggest process, as the first one of a container may only start the server.
server_pid_of() { docker top "$container" -eo pid,rss 2> /dev/null | awk 'NR > 1 && $2 > most { most = $2; pid = $1 } END { print pid + 0 }' || true; }
pid_of() { docker inspect -f '{{.State.Pid}}' "$1" 2> /dev/null || echo 0; }
ask() { python3 bench/use_cases.py ask "$protocol" "$port" "$@"; }

policy_of() { case "$1" in *-lfu) echo allkeys-lfu ;; *) echo allkeys-lru ;; esac; }

start_server() {
  local options=(-d --name "$container" --network host --cpuset-cpus "$server_core")
  local listen=(--bind 127.0.0.1 --port "$port" --save '' --appendonly no)
  if [ -n "$limit_mb" ]; then
    options+=(-e "MAX_MEMORY=${limit_mb}mb")
    listen+=(--maxmemory "${limit_mb}mb" --maxmemory-policy "$(policy_of "$1")")
  fi
  case "$1" in
    hotkeep) docker run "${options[@]}" -v "$binary:/hotkeep:ro" --entrypoint /hotkeep "$redis_image" --port "$port" ;;
    hotkeep-base) docker run "${options[@]}" -v "$base_binary:/hotkeep:ro" --entrypoint /hotkeep "$redis_image" --port "$port" ;;
    hotkeep-lfu)
      docker run "${options[@]}" -v "$binary:/hotkeep:ro" --entrypoint /hotkeep "$redis_image" --port "$port" \
        --maxmemory-policy allkeys-lfu ;;
    valkey | valkey-lfu) docker run "${options[@]}" "$valkey_image" valkey-server "${listen[@]}" ;;
    redis | redis-lfu) docker run "${options[@]}" "$redis_image" redis-server "${listen[@]}" ;;
    memcached) docker run "${options[@]}" "$memcached_image" memcached -l 127.0.0.1 -p "$port" -m "${limit_mb:-4096}" -c 200 -t 1 ;;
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

# Sets server_pid.
start_and_check() {
  start_server "$1" || true
  for _ in $(seq 100); do ! in_use || break; sleep 0.1; done
  server_pid=$(server_pid_of)
  case "$1" in
    valkey* | redis*) note settings "$(ask "CONFIG GET save" "save *" "CONFIG GET appendonly" "appendonly no")" ;;
  esac
}

measure() {
  local case=$1 name=$2 round=$3 protocol=redis server_pid before after
  run=$results/$case-$name-$round
  printf '%s\n' "case=$case" "server=$name" "round=$round" "title=$title" "keys=$keys" "stored=${stored:-$keys}" "grows=$grows" "reply=$reply" \
    > "$run.info"
  [ "$name" != memcached ] || protocol=memcache_text
  echo "$(date -u +%H:%M:%S) $case, round $round, $name" >&2
  ! in_use || fail "port $port is in use"
  start_and_check "$name"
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

# All servers run at the same time, each with a client that sends the same requests at the same rate.
# Redis and Valkey note the last use of a key in whole seconds. At full speed most keys would have the same time,
# and they could not tell which one was not used for longest.
measure_hits() {
  local case=$1 round=$2 step name protocol run server_pid container port
  local server_core=$hit_cores
  local names=() runs=() ports=() pids=() clients=()
  local parts=("${hits_seconds[@]}")
  # The caches need time to take in the new popular keys.
  [ "$pattern" != change ] || parts[2]=$((parts[2] * 2))
  echo "$(date -u +%H:%M:%S) $case, round $round, all servers" >&2
  for step in "${!hit_servers[@]}"; do
    name=${hit_servers[$step]} port=$((first_port + step)) protocol=redis
    container=$prefix-server-$name run=$results/$case-$name-$round
    [ "$name" != memcached ] || protocol=memcache_text
    printf '%s\n' "case=$case" "server=$name" "round=$round" "title=$title" "keys=$keys" "limit_mb=$limit_mb" \
      > "$run.info"
    ! in_use || fail "port $port is in use"
    start_and_check "$name"
    note limited "$(ask "CONFIG GET maxmemory" "maxmemory $((limit_mb * 1024 * 1024))")"
    case "$name" in
      hotkeep-lfu | valkey* | redis*) note policy "$(ask "CONFIG GET maxmemory-policy" "maxmemory-policy $(policy_of "$name")")" ;;
    esac
    # An older version may have no memory limit. This is no error, there is nothing to measure.
    if [ "$name" = hotkeep-base ] && ! grep -qx 'limited=ok' "$run.info"; then
      note unsupported yes
      docker rm -f -v "$container" > /dev/null
      continue
    fi
    note server_allowed "$(allowed_cores "$server_pid")"
    names+=("$name") runs+=("$run") ports+=("$port") pids+=("$server_pid")
  done
  for step in "${!names[@]}"; do
    protocol=redis
    [ "${names[$step]}" != memcached ] || protocol=memcache_text
    taskset -c "$hit_cores" python3 bench/use_cases.py hits "$protocol" "${ports[$step]}" "${runs[$step]}.hits.json" \
      "$pattern" "$keys" "$size" "$rate" "$round" "${parts[@]}" > "${runs[$step]}.hits.txt" 2>&1 &
    clients+=($!)
  done
  for step in "${!names[@]}"; do
    name=${names[$step]} run=${runs[$step]} port=${ports[$step]} protocol=redis
    [ "$name" != memcached ] || protocol=memcache_text
    if wait "${clients[$step]}"; then note client_exit 0; else note client_exit "$?"; fi
    note memory_kb "$(awk '/^VmRSS/ { print $2 }' "/proc/${pids[$step]}/status" 2> /dev/null || echo 0)"
    note keys_after "$(ask count)"
    note server_running "$(docker inspect -f '{{.State.Running}}' "$prefix-server-$name" 2> /dev/null || echo false)"
    docker logs "$prefix-server-$name" > "$run.server.txt" 2>&1 || true
    python3 bench/use_cases.py run "$results" "$run" >&2
  done
  remove_containers
}

# In the other cases one server runs at a time, each run with a new one. Each round starts with a different server.
number=0
for case in "${cases[@]}"; do
  define_case "$case" || fail "no such case: $case"
  if [ -n "$limit_mb" ]; then
    for round in $(seq "$rounds"); do measure_hits "$case" "$round"; done
    continue
  fi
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
