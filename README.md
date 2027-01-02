# hotkeep

Unlike in Redis, writes of other clients may come in between while an MGET reads its keys.

hotkeep listens on 127.0.0.1, or on the addresses given with `--bind`, as in `hotkeep --port 6379 --bind 127.0.0.1 192.0.2.1`.
With any address that is not loopback it starts only if the environment variable `PASSWORD` is set, and clients must log in with that password.
If that password is taken away while hotkeep runs, clients that connect from other machines are refused, unless `protected-mode` is `no`.

hotkeep also starts with an existing `valkey.conf` or `redis.conf`, as in `hotkeep valkey.conf --port 6379`, where an argument counts more than the file.
For each setting that does no harm when left out, such as `hz` or `hash-max-listpack-entries`, it writes one line to stderr and starts.
With settings that it cannot follow and that clients may rely on, such as `appendonly yes`, `daemonize yes` or a `tls-port`, and with unknown names, it does not start and says why.

`SAVE`, `BGSAVE` and `SHUTDOWN SAVE` write the data to the file `hotkeep.data` in the directory where hotkeep was started, and it is loaded at the next start; without one of these commands nothing is saved, unless the setting `save` has save points.
With `--save "3600 1 300 100"` or `CONFIG SET save "3600 1 300 100"` hotkeep saves by itself when more than 3600 seconds have passed since the last save and there is 1 change, or 300 seconds and 100 changes, and `SHUTDOWN` without words and the signal TERM save as well; `""`, the usual value, turns this off.
With save points writes are refused after such a save or `BGSAVE` has failed, until a save works again, unless `stop-writes-on-bgsave-error` is `no`; `FLUSHALL` saves at once, and `SHUTDOWN FORCE` ends hotkeep even when the save fails.
The shards are copied to memory one after the other while other clients go on, so that a saved file is not one moment for all keys, and keys changed together by one `EXEC` may be saved apart.

## Use a cluster through one address

In a cluster, a server answers `MOVED` for a key that another server has, and the client asks there.
With `--cluster-forward-requests yes`, or `CONFIG SET cluster-forward-requests yes`, it asks the other server itself and hands the reply back, so that clients that do not know clusters can use any of the servers.
This is slower than asking the right server.

- Commands without a key, such as `DBSIZE`, `SCAN`, `KEYS` and `FLUSHALL`, still see only the server that the client is connected to.
- The keys of one request must still be in one slot.
- `MULTI`, `WATCH`, commands that wait, such as `BLPOP`, and the channels of `SSUBSCRIBE` are still answered with `MOVED`, as are scripts, functions and `SORT` of users that do not have all rights.
- A connection that has sent `CLIENT CAPA redirect` or uses `CLIENT TRACKING` gets `MOVED` as before.
- The servers log in to each other with `primaryuser` and `primaryauth`, or with `PASSWORD`.

## Move from a running Valkey

hotkeep can be a replica of a running Valkey, so that clients go on writing there while the data is copied.
Start hotkeep with the address and the password of Valkey, here both on one machine; `PASSWORD` is the password of hotkeep itself:

```sh
PASSWORD=secret hotkeep --port 6380 --bind 127.0.0.1 --replicaof 127.0.0.1 6379 --masterauth secret
```

A hotkeep that runs already does the same after `CONFIG SET primaryauth secret` and `REPLICAOF 127.0.0.1 6379`, and loses the data it had.

1. Wait until `INFO replication` on hotkeep shows `master_link_status:up`. With its default settings Valkey starts the copy only after about 5 seconds.
2. Stop the writes on Valkey, with `CLIENT PAUSE 60000 WRITE` or by stopping the clients.
3. The copy is complete when `slave_repl_offset` on hotkeep is the same as `master_repl_offset` on Valkey. `hotkeep_failed_commands` must be 0, else the data differs.
4. Send `REPLICAOF NO ONE` to hotkeep before the pause ends. Until then it refuses writes.
5. Start the clients again with the address of hotkeep. What they still write to Valkey is not copied any more.

If the link is cut, hotkeep connects again and goes on without a new copy as long as the backlog of Valkey holds the missing writes.
A HyperLogLog has the same bytes as on Valkey, so those that came from Valkey and those made on hotkeep can be merged and counted together.
Only those that hotkeep made up to version 0.2.0 keep their older form, also after an update: `PFCOUNT` and `PFMERGE` of one of them together with one in the form of Valkey answer `WRONGTYPE`, until the older key has expired or is deleted.

This was tried with Valkey 9.2.2 and, without expiries of hash fields, with Redis 7.2.17.
From Redis the groups of streams may arrive with other `entries-read` and `lag`, as on a replica of Redis itself.
`tests/move-from-valkey.sh` does such a move from Valkey while clients write, and compares all data.

## Move back to Valkey

A Valkey can be a replica of a running hotkeep in the same way, so that clients go on writing there while the data is copied.
Start Valkey with the address and the password of hotkeep, here both on one machine; `--requirepass` is the password of Valkey itself:

```sh
valkey-server --port 6379 --requirepass secret --replicaof 127.0.0.1 6380 --primaryauth secret
```

A Valkey that runs already does the same after `CONFIG SET primaryauth secret` and `REPLICAOF 127.0.0.1 6380`, and loses the data it had.

1. Wait until `INFO replication` on Valkey shows `master_link_status:up`.
2. Stop the clients that write to hotkeep.
3. The copy is complete when `slave_repl_offset` on Valkey is the same as `master_repl_offset` on hotkeep.
4. Send `REPLICAOF NO ONE` to Valkey, and start the clients again with its address.

Hashes with paths (`PHSET`) are not copied, because Valkey has no such type.
A HyperLogLog that hotkeep made up to version 0.2.0 arrives in the form of Valkey, so that `GET` shows other bytes, and elements that are added to it again there are counted twice.
Valkey logs a command that it cannot run as `This replica is sending an error to its primary`; look for this line before the last step.

To go from Valkey to hotkeep again, follow the steps of the part before this one.

If a command that changes many keys at once, such as `FLUSHDB` or `COPY`, comes during the copy, the copy starts again.
With many such commands the link may come up only when they pause.

This was tried with Valkey 9.2.2 as the replica while 50 clients wrote, and all data was the same after the writes.
With simple commands the link was cut six times and Valkey was stopped for a moment, and it went on without a new copy.
