rust=rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
chmod 755 "$work"
mkdir "$work/build" "$work/tests"
mkdir -p "${SERVER_DIR:-$work/build}/cargo"
ln -s "${SERVER_DIR:-$work/build}" "$work/server"
ln -s "${SERVER_DIR:-$work/build}/cargo" "$work/cargo"
shopt -s nullglob

# The tests get an address besides loopback, but no way out of the machine.
network=hotkeep-tests
docker network inspect "$network" >/dev/null 2>&1 || docker network create --internal "$network" >/dev/null

fetch_crates() {
  timeout -k 5 300 docker run --rm --init --user "$(id -u):$(id -g)" \
    --volume "$root:/hotkeep:ro" --volume "$work/cargo:/cargo" --workdir /hotkeep \
    --env CARGO_HOME=/cargo "$rust" cargo fetch --locked
}

build_image() {
  [ -e "$work/cargo/registry" ] || fetch_crates
  {
    echo "FROM $rust"
    echo 'RUN apt-get update && apt-get install --yes --no-install-recommends make'
    cat
  } | timeout -k 5 300 docker build --quiet --tag hotkeep-tests -
}

run_offline() {
  docker run --rm --init --network "$network" --memory 4g --memory-swap 4g \
    --read-only --tmpfs /tmp:exec --volume "$root:/hotkeep:ro" --workdir /hotkeep \
    --volume "$work/cargo:/cargo:ro" --env CARGO_HOME=/cargo --env CARGO_NET_OFFLINE=true \
    --env CARGO_TARGET_DIR=/tmp/target "$@"
}

run_tests() {
  run_offline --user 65534:65534 --env CARGO_INCREMENTAL=0 --env CARGO_PROFILE_DEV_DEBUG=0 "$@"
}

nothing_to_run() {
  local required=("$root"/tests/required/tests/*.rs)
  [ ! -e "$root/src/main.rs" ] && [ "${#required[@]}" = 0 ] &&
    echo "Nothing to run: there is no src/main.rs and no required test yet."
}

build_server() {
  run_offline --user "$(id -u):$(id -g)" --volume "$work/server:/server" \
    --env CARGO_TARGET_DIR=/server --env CARGO_PROFILE_DEV_OPT_LEVEL=1 \
    --env CARGO_PROFILE_DEV_DEBUG=0 --env SERVER_FLAGS= "$@" \
    "${server_image:-hotkeep-tests}" timeout -k 5 300 \
    sh -c 'cargo rustc --locked --bin hotkeep -- $SERVER_FLAGS'
}

build_tests() {
  local package packages=()
  for package in "$@"; do
    packages+=(--package "$package")
  done
  run_offline --user "$(id -u):$(id -g)" --volume "$work/tests:/tests" \
    --env CARGO_TARGET_DIR=/tests --env CARGO_INCREMENTAL=0 --env CARGO_PROFILE_DEV_DEBUG=0 \
    "$rust" timeout -k 5 300 cargo test --locked "${packages[@]}" --tests --no-run --quiet
}

# The tests need nothing of the image, so they are built while the image is built.
# The server needs make of the image only for the crates it uses, which are in the
# cache. Without a cache it is built after the image.
build_all() {
  local tests image server_image=hotkeep-tests
  fetch_crates
  build_tests required &
  tests=$!
  build_image </dev/null &
  image=$!
  if [ -e "$work/server/debug" ]; then
    server_image=$rust
  else
    wait "$image"
  fi
  build_server "$@"
  wait "$image"
  wait "$tests"
  chmod -R a+rwX "$work/tests"
}

planned() {
  local package file
  for package in "$@"; do
    for file in "$root/tests/$package"/tests/*.planned; do
      echo "$(basename "$file" .planned) $(cat "$file")"
    done
  done | sort
}

compare_with_planned() {
  local output=$1 planned passed
  shift
  planned=$(planned "$@")
  passed=$(
    awk '/^ *Running tests\// { file = $2; sub(/^tests\//, "", file); sub(/\.rs$/, "", file) }
      /^test result:/ { print file, $4 ? $4 : "none" }' "$output" | sort
  )
  if [ -z "$passed" ] || [ "$planned" != "$passed" ]; then
    printf 'planned tests:\n%s\npassed tests:\n%s\n' "$planned" "$passed" >&2
    return 1
  fi
}

run_required_tests() {
  run_tests --volume "$work/server:/server:ro" --env SERVER_BIN=/server/debug/hotkeep \
    --volume "$work/tests:/tests" --env CARGO_TARGET_DIR=/tests "$@" \
    hotkeep-tests timeout -k 5 300 \
    tests/run-side-by-side.sh --package required | tee "$work/required"
  compare_with_planned "$work/required" required
}

report() {
  tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
}
