#!/usr/bin/env bash
# Runs a server that starts again when it ends, and six servers for a cluster that do not.
while true; do
  "$@" --port 6379
  sleep 1
done &
for port in {7001..7006}; do
  mkdir "/tmp/$port"
  cd "/tmp/$port"
  "$@" --port "$port" --cluster-enabled yes --cluster-config-file nodes.conf --cluster-node-timeout 2000 &
done
wait
