use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);
const LIMIT: Duration = Duration::from_secs(10);
const DEBUG: [&str; 2] = ["--enable-debug-command", "yes"];
const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SIZES: [usize; 2] = [3, 600];
const CHANGES: [(&str, &str, &str, &str); 27] = [
    ("DEL {}", ":1\r\n", "none", ":-2\r\n"),
    ("DEL {} none {}", ":1\r\n", "none", ":-2\r\n"),
    ("UNLINK {}", ":1\r\n", "none", ":-2\r\n"),
    ("EXPIRE {} 100", ":1\r\n", "hash", ":100\r\n"),
    ("EXPIRE {} 100 NX", ":1\r\n", "hash", ":100\r\n"),
    ("EXPIRE {} 100 LT", ":1\r\n", "hash", ":100\r\n"),
    ("EXPIRE {} 100 XX", ":0\r\n", "hash", ":-1\r\n"),
    ("EXPIRE {} 100 GT", ":0\r\n", "hash", ":-1\r\n"),
    ("PEXPIRE {} 100000", ":1\r\n", "hash", ":100\r\n"),
    ("EXPIRE {} -1", ":1\r\n", "none", ":-2\r\n"),
    ("EXPIREAT {} 1", ":1\r\n", "none", ":-2\r\n"),
    ("PEXPIREAT {} 1", ":1\r\n", "none", ":-2\r\n"),
    ("PERSIST {}", ":0\r\n", "hash", ":-1\r\n"),
    ("SETNX {} v", ":0\r\n", "hash", ":-1\r\n"),
    ("SET {} v NX", "$-1\r\n", "hash", ":-1\r\n"),
    ("SET {} v XX", "+OK\r\n", "string", ":-1\r\n"),
    ("SET {} v XX EX 100", "+OK\r\n", "string", ":100\r\n"),
    ("SET {} v NX GET", WRONG_TYPE, "hash", ":-1\r\n"),
    ("SET {} v GET", WRONG_TYPE, "hash", ":-1\r\n"),
    ("SET {} v KEEPTTL", "+OK\r\n", "string", ":-1\r\n"),
    ("SET {} v", "+OK\r\n", "string", ":-1\r\n"),
    ("MSETNX {} v free v", ":0\r\n", "hash", ":-1\r\n"),
    ("MSET {} v", "+OK\r\n", "string", ":-1\r\n"),
    (
        "RESTORE {} 0 x",
        "-BUSYKEY Target key name already exists.\r\n",
        "hash",
        ":-1\r\n",
    ),
    ("SORT {} STORE free", WRONG_TYPE, "hash", ":-1\r\n"),
    ("SUNIONSTORE {} none", ":0\r\n", "none", ":-2\r\n"),
    ("COPY none {} REPLACE", ":0\r\n", "hash", ":-1\r\n"),
];
const WRONG: [&str; 46] = [
    "GET {}",
    "GETSET {} v",
    "GETDEL {}",
    "GETEX {} PERSIST",
    "INCR {}",
    "DECRBY {} 2",
    "INCRBYFLOAT {} 1",
    "APPEND {} a",
    "STRLEN {}",
    "GETRANGE {} 0 1",
    "SETRANGE {} 1 a",
    "GETBIT {} 1",
    "SETBIT {} 1 1",
    "BITCOUNT {}",
    "BITPOS {} 1",
    "BITOP AND free {}",
    "BITFIELD {} GET u8 0",
    "BITFIELD {} SET u8 0 1",
    "PFADD {} a",
    "PFCOUNT {}",
    "PFMERGE free {}",
    "LLEN {}",
    "LRANGE {} 0 1",
    "LPOP {}",
    "LPOS {} a",
    "LMOVE {} free LEFT LEFT",
    "BLPOP {} 0.01",
    "SCARD {}",
    "SMEMBERS {}",
    "SINTER {}",
    "SUNIONSTORE free {}",
    "SPOP {}",
    "SMOVE {} free a",
    "ZCARD {}",
    "ZRANGE {} 0 1",
    "ZUNION 1 {}",
    "ZPOPMIN {}",
    "GEOSEARCH {} FROMMEMBER a BYRADIUS 1 m",
    "XLEN {}",
    "XRANGE {} - +",
    "XREAD STREAMS {} 0",
    "XINFO STREAM {}",
    "SORT {}",
    "SORT_RO {}",
    "DELIFEQ {} 5",
    "SET {} v IFEQ 5",
];

fn start(check: impl Fn(&mut Connection)) {
    let server = start_server_with(&DEBUG, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    check(&mut connection);
}

fn fill(connection: &mut Connection, key: &str, count: usize) {
    let names: Vec<_> = (0..count).map(|field| format!("f{field}")).collect();
    let line = format!("HSET {key} {} 5", names.join(" 5 "));
    run(connection, &line, format!(":{count}\r\n").as_bytes());
    let line = format!("HPEXPIRE {key} 1 FIELDS {count} {}", names.join(" "));
    let reply = format!("*{count}\r\n{}", ":1\r\n".repeat(count));
    run(connection, &line, reply.as_bytes());
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&support::request(&words));
    connection.receive_for(Duration::from_millis(5)).0
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let start = Instant::now();
    while answer(connection, line) != wanted.as_bytes() {
        assert!(start.elapsed() < LIMIT, "{line} is never {wanted}");
    }
}

fn expect(connection: &mut Connection, key: &str, kind: &str, length: usize) {
    run(
        connection,
        &format!("TYPE {key}"),
        format!("+{kind}\r\n").as_bytes(),
    );
    if kind == "hash" {
        let length = format!(":{length}\r\n");
        run(connection, &format!("HLEN {key}"), length.as_bytes());
        run(connection, &format!("HGETALL {key}"), b"*0\r\n");
    }
}

fn remove_all(connection: &mut Connection) {
    run(connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
    wait_for(connection, "DBSIZE", ":0\r\n");
    run(connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
}

#[test]
fn commands_that_change_a_key_find_the_hash() {
    start(|connection| {
        for count in SIZES {
            for (number, (line, reply, kind, left)) in CHANGES.into_iter().enumerate() {
                let key = format!("changed-{count}-{number}");
                fill(connection, &key, count);
                sleep(ENDED / 10);
                run(connection, &line.replace("{}", &key), reply.as_bytes());
                expect(connection, &key, kind, count);
                run(connection, &format!("TTL {key}"), left.as_bytes());
                run(connection, "EXISTS free", b":0\r\n");
            }
        }
    });
}

#[test]
fn commands_of_other_types_are_refused() {
    start(|connection| {
        for count in SIZES {
            let key = format!("wrong-{count}");
            fill(connection, &key, count);
            sleep(ENDED);
            for line in WRONG {
                run(connection, &line.replace("{}", &key), WRONG_TYPE.as_bytes());
                expect(connection, &key, "hash", count);
            }
            run(connection, &format!("MGET {key}"), b"*1\r\n$-1\r\n");
            run(connection, "EXISTS free", b":0\r\n");
        }
    });
}

#[test]
fn the_hash_is_listed_and_chosen() {
    start(|connection| {
        for count in SIZES {
            let key = format!("listed-{count}");
            fill(connection, &key, count);
            sleep(ENDED);
            let bulk = format!("${}\r\n{key}\r\n", key.len());
            for line in ["KEYS *", "KEYS list*", &format!("KEYS {key}")] {
                run(connection, line, format!("*1\r\n{bulk}").as_bytes());
            }
            let found = format!("*2\r\n$1\r\n0\r\n*1\r\n{bulk}");
            for options in ["", " TYPE hash", " MATCH list*"] {
                let line = format!("SCAN 0 COUNT 1000{options}");
                run(connection, &line, found.as_bytes());
            }
            run(
                connection,
                "SCAN 0 COUNT 1000 TYPE string",
                b"*2\r\n$1\r\n0\r\n*0\r\n",
            );
            run(connection, "RANDOMKEY", bulk.as_bytes());
            run(connection, "DBSIZE", b":1\r\n");
            remove_all(connection);
            run(connection, "KEYS *", b"*0\r\n");
            run(connection, "RANDOMKEY", b"$-1\r\n");
        }
    });
}

#[test]
fn a_dump_keeps_the_ended_fields() {
    start(|connection| {
        fill(connection, "dumped", 3);
        sleep(ENDED);
        let script = "return{redis.call('RESTORE',KEYS[2],0,redis.call('DUMP',KEYS[1]))}";
        let words = [b"EVAL", script.as_bytes(), b"2", b"dumped", b"restored"];
        connection.send(&support::request(&words));
        connection.expect_reply(b"*1\r\n+OK\r\n");
        expect(connection, "restored", "hash", 3);
        remove_all(connection);
    });
}

#[test]
fn ended_fields_go_along_to_another_key_and_are_removed_there() {
    start(|connection| {
        for count in SIZES {
            for (line, reply, stays) in [
                ("RENAME from to", "+OK\r\n", false),
                ("RENAMENX from to", ":1\r\n", false),
                ("COPY from to", ":1\r\n", true),
            ] {
                fill(connection, "from", count);
                sleep(ENDED);
                run(connection, line, reply.as_bytes());
                expect(
                    connection,
                    "from",
                    ["none", "hash"][usize::from(stays)],
                    count,
                );
                expect(connection, "to", "hash", count);
                remove_all(connection);
            }
            fill(connection, "moved", count);
            sleep(ENDED);
            run(connection, "MOVE moved 1", b":1\r\n");
            run(connection, "COPY moved moved DB 1", b":0\r\n");
            run(connection, "DBSIZE", b":0\r\n");
            run(connection, "SELECT 1", OK);
            expect(connection, "moved", "hash", count);
            run(connection, "COPY moved moved DB 0", b":1\r\n");
            remove_all(connection);
            run(connection, "SELECT 0", OK);
            remove_all(connection);
        }
    });
}

#[test]
fn a_target_with_ended_fields_is_taken() {
    start(|connection| {
        fill(connection, "target", 3);
        run(connection, "SET source v", OK);
        sleep(ENDED);
        for line in ["RENAMENX source target", "COPY source target"] {
            run(connection, line, b":0\r\n");
            expect(connection, "target", "hash", 3);
        }
        run(connection, "COPY source target REPLACE", b":1\r\n");
        run(connection, "GET target", b"$1\r\nv\r\n");
        fill(connection, "renamed", 3);
        sleep(ENDED);
        run(connection, "RENAME renamed renamed", OK);
        run(connection, "RENAMENX renamed renamed", b":0\r\n");
        run(connection, "RENAME source renamed", OK);
        run(connection, "GET renamed", b"$1\r\nv\r\n");
        run(connection, "DBSIZE", b":2\r\n");
    });
}

#[test]
fn a_replica_follows_the_changes_and_loses_the_moved_hashes() {
    let (first, second) = (
        start_server_with(&DEBUG, &[]),
        start_server_with(&DEBUG, &[]),
    );
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    run(&mut primary, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "SET mark 0", OK);
    wait_for(&mut replica, "GET mark", "$1\r\n0\r\n");
    for count in SIZES {
        for name in ["renamed", "copied", "deleted", "kept", "set"] {
            fill(&mut primary, &format!("{name}-{count}"), count);
        }
    }
    sleep(ENDED);
    for count in SIZES {
        run(
            &mut primary,
            &format!("RENAME renamed-{count} new-{count}"),
            OK,
        );
        run(
            &mut primary,
            &format!("COPY copied-{count} copy-{count}"),
            b":1\r\n",
        );
        run(&mut primary, &format!("DEL deleted-{count}"), b":1\r\n");
        run(&mut primary, &format!("EXPIRE kept-{count} 100"), b":1\r\n");
        run(&mut primary, &format!("SET set-{count} v XX"), OK);
    }
    run(&mut primary, "SET mark 1", OK);
    wait_for(&mut replica, "GET mark", "$1\r\n1\r\n");
    for connection in [&mut primary, &mut replica] {
        run(connection, "DBSIZE", b":11\r\n");
        for count in SIZES {
            for name in ["new", "copied", "copy", "kept"] {
                expect(connection, &format!("{name}-{count}"), "hash", count);
            }
        }
    }
    run(&mut primary, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
    for connection in [&mut primary, &mut replica] {
        wait_for(connection, "DBSIZE", ":3\r\n");
    }
}

fn expect_exec(connection: &mut Connection, runs: bool) {
    run(connection, "MULTI", OK);
    run(connection, "PING", b"+QUEUED\r\n");
    let reply: &[u8] = if runs { b"*1\r\n+PONG\r\n" } else { b"*-1\r\n" };
    run(connection, "EXEC", reply);
}

#[test]
fn only_the_removal_of_ended_fields_changes_a_watched_hash() {
    let server = start_server_with(&DEBUG, &[]);
    let [mut watcher, mut other] = ["watcher: ", "other: "].map(|name| server.connect(name));
    run(&mut other, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    for (count, stays) in [(3, false), (3, true), (600, false), (600, true)] {
        let key = format!("watched-{count}-{stays}");
        fill(&mut other, &key, count);
        if stays {
            run(&mut other, &format!("HSET {key} last 5"), b":1\r\n");
        }
        run(&mut watcher, &format!("WATCH {key}"), OK);
        sleep(ENDED);
        expect_exec(&mut watcher, true);
        run(&mut watcher, &format!("WATCH {key}"), OK);
        let length = format!(":{}\r\n", count + usize::from(stays));
        run(&mut other, &format!("HLEN {key}"), length.as_bytes());
        run(&mut other, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
        wait_for(
            &mut other,
            &format!("HLEN {key}"),
            [":0\r\n", ":1\r\n"][usize::from(stays)],
        );
        run(&mut other, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
        expect_exec(&mut watcher, false);
    }
}
