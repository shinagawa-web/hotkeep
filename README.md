# hotkeep

Unlike in Redis, writes of other clients may come in between while an MGET reads its keys.

hotkeep listens on 127.0.0.1, or on the addresses given with `--bind`, as in `hotkeep --port 6379 --bind 127.0.0.1 192.0.2.1`.
With any address that is not loopback it starts only if the environment variable `PASSWORD` is set, and clients must log in with that password.

`SAVE`, `BGSAVE` and `SHUTDOWN SAVE` write the data to the file `hotkeep.data` in the directory where hotkeep was started, and it is loaded at the next start; without one of these commands nothing is saved.
The shards are copied to memory one after the other while other clients go on, so that a saved file is not one moment for all keys, and keys changed together by one `EXEC` may be saved apart.
