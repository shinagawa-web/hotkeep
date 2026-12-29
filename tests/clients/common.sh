python=python:3.13-slim@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f
node=node:24-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202
ruby=ruby:3.4@sha256:91a3d72825fc895c2dc4a3216a5c354e67a6989ae1d009229bb6904d25ac9bf0
composer=composer:2@sha256:e9b7acaf51666397cca0df2e570b7e1bf01a3bb8154737244025b6e215baaa0e
php=php:8.4-cli@sha256:d651ca5519da2540f5c7c90488f6e6296a8a768abe6d379a6f53b73d5c413b89
go=golang:1.27.3-bookworm@sha256:dc0963f32053e4bc451d24d87e3892d42d01021b61f093e98eb95c0352bb84b0
maven=maven:3-eclipse-temurin-21@sha256:f730a52ec8fe6a7d1de467e7e06f5dc002691ef6c631ef6b7fb166f56b6e1ba2
valkey=$(sed -n 's/^valkey=//p' "$root/tests/run-on-valkey.sh")

mkdir "$work/results"
cp -r "$root/tests/clients" "$work/clients"

in_client() {
  local directory=$1
  shift
  docker run --rm --init --user "$(id -u):$(id -g)" --env HOME=/tmp \
    --volume "$work/clients:/clients" --workdir "/clients/$directory" "$@"
}
