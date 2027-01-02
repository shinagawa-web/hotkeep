use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);
const LIMIT: Duration = Duration::from_secs(10);
const DEBUG: [&str; 2] = ["--enable-debug-command", "yes"];
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SIZES: [(usize, &str); 2] = [(3, "listpack"), (600, "hashtable")];
const WRITES: [(&str, &str, usize, &str); 8] = [
    ("HSET {} f0 9", ":1\r\n", 0, "9"),
    ("HSET {} new 9", ":1\r\n", 1, ""),
    ("HSET {} f0 8 f0 9 new 1", ":2\r\n", 1, "9"),
    ("HDEL {} f0", ":0\r\n", 0, ""),
    ("HDEL {} f0 f1 f2", ":0\r\n", 0, ""),
    ("HDEL {} none", ":0\r\n", 0, ""),
    ("HINCRBY {} f0 3", ":3\r\n", 0, "3"),
    ("HINCRBY {} new 3", ":3\r\n", 1, ""),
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

fn expect_hash(connection: &mut Connection, key: &str, length: usize, encoding: &str) {
    let encoding = format!("${}\r\n{encoding}\r\n", encoding.len());
    let length = format!(":{length}\r\n");
    for (name, reply) in [
        ("EXISTS", ":1\r\n"),
        ("TYPE", "+hash\r\n"),
        ("TTL", ":-1\r\n"),
        ("PTTL", ":-1\r\n"),
        ("OBJECT ENCODING", &encoding),
        ("HLEN", &length),
    ] {
        run(connection, &format!("{name} {key}"), reply.as_bytes());
    }
}

fn expect_none(connection: &mut Connection, key: &str) {
    for (name, reply) in [
        ("EXISTS", ":0\r\n"),
        ("TYPE", "+none\r\n"),
        ("TTL", ":-2\r\n"),
        ("HLEN", ":0\r\n"),
    ] {
        run(connection, &format!("{name} {key}"), reply.as_bytes());
    }
}

fn expect_field(connection: &mut Connection, key: &str, value: &str) {
    let reply = match value {
        "" => "$-1\r\n".into(),
        _ => format!("$1\r\n{value}\r\n"),
    };
    run(connection, &format!("HGET {key} f0"), reply.as_bytes());
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let start = Instant::now();
    loop {
        connection.send(&request(&words));
        let (reply, _) = connection.receive_for(Duration::from_millis(5));
        if reply == wanted.as_bytes() {
            return;
        }
        assert!(start.elapsed() < LIMIT, "{line} is never {wanted}");
    }
}

#[test]
fn the_hash_is_there_until_its_fields_are_removed() {
    start(|connection| {
        for (count, encoding) in SIZES {
            let key = format!("hash-{count}");
            fill(connection, &key, count);
            sleep(ENDED);
            expect_hash(connection, &key, count, encoding);
            run(connection, &format!("EXISTS {key} none {key}"), b":2\r\n");
            run(connection, &format!("HGETALL {key}"), b"*0\r\n");
            run(connection, &format!("HKEYS {key}"), b"*0\r\n");
            expect_field(connection, &key, "");
        }
        run(connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
        wait_for(connection, "DBSIZE", ":0\r\n");
        for (count, _) in SIZES {
            expect_none(connection, &format!("hash-{count}"));
        }
    });
}

#[test]
fn writes_find_the_hash_and_leave_its_ended_fields() {
    start(|connection| {
        for (count, encoding) in SIZES {
            for (number, (line, reply, added, value)) in WRITES.into_iter().enumerate() {
                let key = format!("hash-{count}-{number}");
                fill(connection, &key, count);
                sleep(ENDED);
                run(connection, &line.replace("{}", &key), reply.as_bytes());
                expect_hash(connection, &key, count + added, encoding);
                expect_field(connection, &key, value);
                run(connection, &format!("HGET {key} f1"), b"$-1\r\n");
            }
        }
    });
}

#[test]
fn a_written_hash_keeps_only_what_was_written_when_the_others_are_removed() {
    start(|connection| {
        for (count, encoding) in SIZES {
            let key = format!("hash-{count}");
            fill(connection, &key, count);
            sleep(ENDED);
            run(connection, &format!("HSET {key} f0 9"), b":1\r\n");
            expect_hash(connection, &key, count, encoding);
            run(connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
            wait_for(connection, &format!("HLEN {key}"), ":1\r\n");
            run(connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
            expect_field(connection, &key, "9");
        }
    });
}

#[test]
fn a_hash_stays_when_its_last_field_that_had_not_ended_is_deleted() {
    start(|connection| {
        fill(connection, "hash", 3);
        run(connection, "HSET hash last 5", b":1\r\n");
        sleep(ENDED);
        run(connection, "HDEL hash last", b":1\r\n");
        expect_hash(connection, "hash", 3, "listpack");
    });
}

#[test]
fn a_write_of_another_group_is_refused() {
    start(|connection| {
        fill(connection, "hash", 3);
        sleep(ENDED);
        for line in ["LPUSH hash a", "SADD hash a", "ZADD hash 1 a"] {
            run(connection, line, WRONG_TYPE);
        }
        expect_hash(connection, "hash", 3, "listpack");
    });
}

#[test]
fn a_transaction_and_a_script_find_the_hash() {
    start(|connection| {
        fill(connection, "hash", 3);
        sleep(ENDED);
        run(connection, "MULTI", OK);
        for line in ["EXISTS hash", "HINCRBY hash new 2", "HLEN hash"] {
            run(connection, line, b"+QUEUED\r\n");
        }
        run(connection, "EXEC", b"*3\r\n:1\r\n:2\r\n:4\r\n");
        let script = "EVAL return{redis.call('EXISTS',KEYS[1]),redis.call('HLEN',KEYS[1])} 1 hash";
        run(connection, script, b"*2\r\n:1\r\n:4\r\n");
    });
}

#[test]
fn a_replica_has_the_same_hash_and_loses_it_with_the_primary() {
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
    for (count, encoding) in SIZES {
        let key = |number| format!("hash-{count}-{number}");
        for number in 0..WRITES.len() {
            fill(&mut primary, &key(number), count);
        }
        sleep(ENDED);
        for (number, (line, reply, ..)) in WRITES.iter().enumerate() {
            let line = line.replace("{}", &key(number));
            run(&mut primary, &line, reply.as_bytes());
        }
        run(&mut primary, &format!("SET mark {count}"), OK);
        let length = count.to_string().len();
        wait_for(
            &mut replica,
            "GET mark",
            &format!("${length}\r\n{count}\r\n"),
        );
        for (number, (_, _, added, value)) in WRITES.iter().enumerate() {
            for connection in [&mut primary, &mut replica] {
                expect_hash(connection, &key(number), count + added, encoding);
                expect_field(connection, &key(number), value);
            }
        }
    }
    run(&mut primary, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
    for connection in [&mut primary, &mut replica] {
        wait_for(connection, "DBSIZE", ":11\r\n");
        expect_none(connection, "hash-3-3");
        expect_none(connection, "hash-600-5");
        wait_for(connection, "HLEN hash-600-2", ":2\r\n");
    }
}
