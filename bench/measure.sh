#!/usr/bin/env bash
set -euo pipefail

usage="usage: bench/measure.sh full|short [1|2]"
started_at=$SECONDS

redis=redis:8.12.2@sha256:1a83f8503a70bf0197c8a1dbf96a12ade5954714e9170955cc6e9159431b7a71
valkey=valkey/valkey:9.2.2@sha256:4f4df4329a2987d49cc51196136f523cbba2f8bd331cca23a7d85ca058e2d28d
memcached=memcached:1.6.47@sha256:7556bda7586467eb8af585e31bb15d105885ca3aab93e4f60c05178e3ca733ea
memtier=redislabs/memtier_benchmark:2.6.2@sha256:f7bf8bb665100443e5737a02cf0ce0566d731084aafd2fe76d5e3a38f3a95d7b

servers_on_1="redis valkey memcached redis-again"
servers_on_2="redis redis-io-threads valkey valkey-io-threads memcached"

first_port=16399
threads=2
clients=25
no_snapshots=(--save '' --appendonly no)

case "${1:-}" in
  full) rounds=3 seconds=5 fixed_seconds=10 keys=1000000 ;;
  short) rounds=1 seconds=2 fixed_seconds=2 keys=100000 ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
mode=$1
case "${2:-}" in
  "") core_counts="1 2" ;;
  1 | 2) core_counts=$2 ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
warmup=1

fail() { echo "$*" >&2; exit 1; }

[ "$(uname -s)" = Linux ] || fail "this needs Linux"
[ "$(id -u)" = 0 ] || fail "this needs root, to keep each busy thread on a core of its own"
for tool in docker python3 lscpu taskset; do
  command -v "$tool" > /dev/null || fail "this needs $tool"
done

docker info > /dev/null 2>&1 || fail "docker info fails: is the Docker daemon running, and may this user use it?"

prefix=hotkeep-bench-$$
load=$prefix-load
containers=("$load")
remove_containers() { docker rm -f -v "${containers[@]}" > /dev/null 2>&1 || true; }
trap remove_containers EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mapfile -t usable < <(python3 -c 'import os; print(*sorted(os.sched_getaffinity(0)), sep="\n")')
[ "${#usable[@]}" -ge 4 ] || fail "this needs 4 cores, there are ${#usable[@]}"
siblings() { cat "/sys/devices/system/cpu/cpu$1/topology/thread_siblings_list" 2> /dev/null || echo "$1"; }
firsts=()
grouped=()
declare -A seen
for cpu in "${usable[@]}"; do
  group=$(siblings "$cpu")
  [ -z "${seen[$group]:-}" ] || continue
  seen[$group]=1
  firsts+=("$cpu")
  for other in "${usable[@]}"; do
    [ "$(siblings "$other")" != "$group" ] || grouped+=("$other")
  done
done
if [ "${#firsts[@]}" -ge 4 ]; then cores=("${firsts[@]}"); else cores=("${grouped[@]}"); fi
load_cores=${cores[2]},${cores[3]}
shared=no
for s in "${cores[@]:0:2}"; do
  for l in "${cores[@]:2:2}"; do
    [ "$(siblings "$s")" != "$(siblings "$l")" ] || shared=yes
  done
done

cd "$(dirname "$0")/.."
results=bench/results/$(date -u +%Y%m%dT%H%M%SZ)-$mode
mkdir -p "$results/stored"

for image in "$redis" "$valkey" "$memcached" "$memtier"; do
  docker image inspect "$image" > /dev/null 2>&1 || docker pull "$image"
done

busy_and_all() { awk '/^cpu / { print $2 + $3 + $4 + $7 + $8 + $9, $2 + $3 + $4 + $5 + $6 + $7 + $8 + $9 }' /proc/stat; }
read -r busy_1 all_1 < <(busy_and_all)
sleep 3
read -r busy_2 all_2 < <(busy_and_all)
busy_percent=$((100 * (busy_2 - busy_1) / (all_2 - all_1)))
other_containers=$(docker ps -q | wc -l)
if [ "$busy_percent" -ge 5 ] || [ "$other_containers" -gt 0 ]; then
  echo "warning: other work on this machine: $busy_percent % of all cores in use, $other_containers other containers" >&2
fi

others=$(printf '%s\n' "${usable[@]}" | grep -vxF -e "${cores[0]}" -e "${cores[1]}" | paste -sd,)
taskset -cp "$others" $$ > /dev/null

declare -A ports pids

in_use() { (: < "/dev/tcp/127.0.0.1/$port") 2> /dev/null; }
ask() {
  timeout 5 bash -c 'exec 3<> "/dev/tcp/127.0.0.1/$1"; printf "%s\r\nquit\r\n" "$2" >&3; cat <&3' ask "$port" "$1" \
    2> /dev/null | tr -d '\r'
}

start_server() {
  local options=(-d --name "$prefix-$1" --network host --cpuset-cpus "$server_cores")
  local listen=(--bind 127.0.0.1 --port "$port")
  case "$1" in
    redis | redis-again)
      docker run "${options[@]}" "$redis" redis-server "${listen[@]}" "${no_snapshots[@]}" ;;
    redis-io-threads)
      docker run "${options[@]}" "$redis" redis-server "${listen[@]}" "${no_snapshots[@]}" --io-threads 2 ;;
    valkey)
      docker run "${options[@]}" "$valkey" valkey-server "${listen[@]}" "${no_snapshots[@]}" ;;
    valkey-io-threads)
      docker run "${options[@]}" "$valkey" valkey-server "${listen[@]}" "${no_snapshots[@]}" --io-threads 2 ;;
    memcached)
      docker run "${options[@]}" "$memcached" memcached -l 127.0.0.1 -p "$port" -m 4096 -c 200 -t "$core_count" ;;
  esac > /dev/null
}

protocol_of() { case "$1" in memcached) echo memcache_text ;; *) echo redis ;; esac; }

stored_keys() {
  case "$1" in
    memcached) ask stats | awk '$2 == "curr_items" { print $3 }' ;;
    *) ask DBSIZE | sed -n 's/^://p' ;;
  esac
}

evicted_keys() {
  case "$1" in
    memcached) ask stats | awk '$2 == "evictions" { print $3 }' ;;
    *) ask "INFO stats" | sed -n 's/^evicted_keys://p' ;;
  esac
}

snapshot_settings() {
  case "$1" in
    memcached) echo none ;;
    *) { ask "CONFIG GET save"; ask "CONFIG GET appendonly"; } | grep -v -e '^[*$+]' | paste -sd' ' ;;
  esac
}

snapshots_made() {
  case "$1" in
    memcached) echo none ;;
    *) ask "INFO persistence" | grep -E '^(rdb_saves|rdb_bgsave_in_progress|rdb_last_bgsave_time_sec|aof_enabled):' | paste -sd' ' ;;
  esac
}

pid_of() { docker inspect -f '{{.State.Pid}}' "$1" 2> /dev/null || echo 0; }
server_pid_of() { docker top "$prefix-$1" -eo pid,rss 2> /dev/null | awk 'NR > 1 && $2 > most { most = $2; pid = $1 } END { print pid + 0 }' || true; }
cpu_ticks() { awk '{ sub(/.*\) /, ""); print $12 + $13 }' "/proc/$1/stat" 2> /dev/null || echo 0; }

thread_ticks() {
  local task
  for task in "/proc/$1/task"/*; do
    echo "$(cpu_ticks "$1/task/${task##*/}") ${task##*/}"
  done
}

pin_busiest() {
  local pid=$1 pinned=0 tid
  shift
  while [ $# -gt 0 ] && read -r _ tid; do
    ! taskset -cp "$1" "$tid" > /dev/null 2>&1 || pinned=$((pinned + 1))
    shift
  done < <(thread_ticks "$pid" | sort -rn)
  echo "$pinned"
}

note() { echo "$1=$2" >> "$run.info"; }

note_cores() {
  local task
  for task in "/proc/$2/task"/*; do
    awk -v role="$1" 'FNR == 1 && FILENAME ~ /stat$/ { sub(/.*\) /, ""); on = $37 }
      /^Cpus_allowed_list/ { print role, on, $2 }' "$task/stat" "$task/status" 2> /dev/null || true
  done
}

run_load() {
  local name=$1 pid
  shift
  docker run -d --name "$load" --network host --cpuset-cpus "$load_cores" --user "$(id -u):$(id -g)" \
    -v "$PWD/$results:/results" "$memtier" -h 127.0.0.1 -p "$port" -P "$protocol" --hide-histogram \
    -t "$threads" -c "$clients" --distinct-client-seed --request-timeout 10 --key-minimum 1 --key-maximum "$keys" \
    -d "$size" --json-out-file "/results/${run#"$results"/}.$name.json" "$@" > /dev/null
  if [ "$name" = measured ]; then
    pid=$(pid_of "$load")
    sleep 0.3
    note load_threads_pinned "$(pin_busiest "$pid" "${cores[2]}" "${cores[3]}")"
    while [ "$(docker inspect -f '{{.State.Running}}' "$load")" = true ]; do
      note_cores load "$pid"
      note_cores server "$server_pid"
      sleep 0.5
    done | sort -u > "$run.cores"
  fi
  note "$name"_exit "$(docker wait "$load")"
  docker logs "$load" > "$run.$name.txt" 2>&1
  docker rm -v "$load" > /dev/null
}

start_servers() {
  local list=servers_on_$core_count name
  size=$1
  server_cores=${cores[0]}
  [ "$core_count" = 1 ] || server_cores+=,${cores[1]}
  port=$first_port
  containers=("$load")
  for name in ${!list}; do
    echo "$(date -u +%H:%M:%S) start $name, server cores: $core_count, value size $size" >&2
    port=$((port + 1))
    ports[$name]=$port
    protocol=$(protocol_of "$name")
    run=$results/stored/$core_count-$size-$name
    ! in_use || fail "port $port is in use"
    containers+=("$prefix-$name")
    start_server "$name"
    for _ in $(seq 100); do ! in_use || break; sleep 0.1; done
    run_load load --ratio 1:0 --key-pattern P:P -n allkeys --pipeline 50
    pids[$name]=$(server_pid_of "$name")
    if [ "$core_count" = 2 ]; then
      note server_threads_pinned "$(pin_busiest "${pids[$name]}" "${cores[0]}" "${cores[1]}")"
    fi
    note memory_kb "$(awk '/^VmRSS/ { print $2 }' "/proc/${pids[$name]}/status" 2> /dev/null || echo 0)"
  done
}

stop_servers() {
  local list=servers_on_$core_count name
  for name in ${!list}; do
    docker logs "$prefix-$name" > "$results/stored/$core_count-$size-$name.server.txt" 2>&1
  done
  remove_containers
}

measure() {
  local case=$1 name=$2 round=$3 time=$4 pattern=R:R pipeline=1 server_pid before after
  local stored=stored/$core_count-$size-$name
  local extra=()
  case "$case" in
    pipeline) pipeline=16 ;;
    skew) pattern=Z:Z ;;
    fixed) extra=(--rate-limiting "$((rate / (threads * clients)))") ;;
  esac
  port=${ports[$name]}
  server_pid=${pids[$name]}
  protocol=$(protocol_of "$name")
  run=$results/$case-$core_count-$name-$round
  printf '%s\n' "case=$case" "core_count=$core_count" "server=$name" "round=$round" "rate=$rate" "seconds=$time" \
    "server_cores=$server_cores" "stored=$stored" > "$run.info"
  cat "$results/$stored.info" >> "$run.info"
  echo "$(date -u +%H:%M:%S) $case, server cores: $core_count, round $round, $name" >&2

  note settings "$(snapshot_settings "$name" || true)"
  note keys_before "$(stored_keys "$name" || true)"
  run_load warmup --ratio 1:9 --key-pattern "$pattern" --pipeline "$pipeline" --test-time "$warmup" "${extra[@]}"
  before=$(cpu_ticks "$server_pid")
  run_load measured --ratio 1:9 --key-pattern "$pattern" --pipeline "$pipeline" --test-time "$time" "${extra[@]}"
  after=$(cpu_ticks "$server_pid")
  note cpu_ms "$(((after - before) * 1000 / $(getconf CLK_TCK)))"
  note keys_after "$(stored_keys "$name" || true)"
  note evicted "$(evicted_keys "$name" || true)"
  note snapshots "$(snapshots_made "$name" || true)"
  note server_running "$(docker inspect -f '{{.State.Running}}' "$prefix-$name")"
  python3 bench/tables.py --run "$run" "$results" >&2
}

run_case() {
  local list=servers_on_$core_count round name
  for round in $(seq "$2"); do
    for name in ${!list}; do measure "$1" "$name" "$round" "$3"; done
  done
}

cat > "$results/environment" << END
mode=$mode
date=$(date -u +%Y-%m-%dT%H:%M:%SZ)
cpu=$(lscpu | sed -n 's/^Model name: *//p' | paste -sd,)
machine=$(uname -srm)
memory_kb=$(awk '/^MemTotal/ { print $2 }' /proc/meminfo)
docker=$(docker version -f '{{.Server.Version}}')
threads_per_core_in_lscpu=$(lscpu | sed -n 's/^Thread(s) per core: *//p')
sibling_cores_in_linux=$(printf '%s\n' "${!seen[@]}" | sort -V | paste -sd' ')
server_cores=${cores[0]},${cores[1]}
load_cores=$load_cores
server_and_load_are_siblings_in_linux=$shared
cpu_use_before_start=$busy_percent % of all cores
load_average_at_start=$(cut -d' ' -f1-3 /proc/loadavg)
other_containers_at_start=$other_containers
redis_image=$redis
valkey_image=$valkey
memcached_image=$memcached
memtier_image=$memtier
redis_and_valkey_options=${no_snapshots[*]@Q}
connections=$((threads * clients)) in $threads threads
core_counts=$core_counts
servers_on_1=$servers_on_1
servers_on_2=$servers_on_2
rounds=$rounds
seconds=$seconds
fixed_rate_seconds=$fixed_seconds
warmup_seconds=$warmup
keys=$keys
END

measure_on_1() {
  start_servers 64
  run_case base "$rounds" "$seconds"
  run_case pipeline "$rounds" "$seconds"
  run_case skew "$rounds" "$seconds"
  if rate=$(python3 bench/tables.py --half-of-redis "$results"); then
    echo "fixed_rate=$rate" >> "$results/environment"
    run_case fixed 1 "$fixed_seconds"
  else
    echo "no run at the fixed rate: no base run of redis counts" >&2
  fi
  stop_servers
  rate=0
  start_servers 1024
  run_case large "$rounds" "$seconds"
  stop_servers
}

measure_on_2() {
  start_servers 64
  run_case pipeline "$rounds" "$seconds"
  stop_servers
}

rate=0
for core_count in $core_counts; do "measure_on_$core_count"; done

echo "total_seconds=$((SECONDS - started_at))" >> "$results/environment"
python3 bench/tables.py "$results" | tee "$results/tables.md"
echo "raw results: $results" >&2
echo "total time: $((SECONDS - started_at)) seconds" >&2
