# hotkeep

Unlike in Redis, writes of other clients may come in between while an MGET reads its keys.

hotkeep listens on 127.0.0.1, or on the addresses given with `--bind`, as in `hotkeep --port 6379 --bind 127.0.0.1 192.0.2.1`.
With any address that is not loopback it starts only if the environment variable `PASSWORD` is set, and clients must log in with that password.

`SAVE`, `BGSAVE` and `SHUTDOWN SAVE` write the data to the file `hotkeep.data` in the directory where hotkeep was started, and it is loaded at the next start; without one of these commands nothing is saved.
The shards are copied to memory one after the other while other clients go on, so that a saved file is not one moment for all keys, and keys changed together by one `EXEC` may be saved apart.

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
A HyperLogLog that came from Valkey cannot be merged or counted together with one that `PFADD` made new on hotkeep, also while hotkeep is a replica.

This was tried with Valkey 9.2.2 and, without expiries of hash fields, with Redis 7.2.17.
From Redis the groups of streams may arrive with other `entries-read` and `lag`, as on a replica of Redis itself.
`tests/move-from-valkey.sh` does such a move from Valkey while clients write, and compares all data.
