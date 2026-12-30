use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, request, run, start_server};

const QUESTIONS: [&str; 5] = [
    "LRANGE list 0 -1",
    "HGET hash b",
    "HLEN hash",
    "SCARD set",
    "ZRANGE zset 0 -1 WITHSCORES",
];

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = bulk(b"end of the reply");
    connection.send(&request(&words));
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn wait_until_same(primary: &mut Connection, replica: &mut Connection, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while answer(replica, line) != answer(primary, line) {
        assert!(Instant::now() < deadline, "{line} differs on the replica");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn removed_items_are_removed_on_a_replica() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    run(&mut primary, "RPUSH list a b c d e f g", b":7\r\n");
    run(&mut primary, "HSET hash a 1 b 2 c 3", b":3\r\n");
    run(&mut primary, "SADD set a b c", b":3\r\n");
    run(&mut primary, "ZADD zset 1 a 2 b 3 c", b":3\r\n");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    for question in QUESTIONS {
        wait_until_same(&mut primary, &mut replica, question);
    }

    for (line, reply) in [
        ("LPOP list", "$1\r\na\r\n"),
        ("RPOP list", "$1\r\ng\r\n"),
        ("LPOP list 2", "*2\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ("RPOP list 0", "*0\r\n"),
        ("HDEL hash a missing", ":1\r\n"),
        ("SREM set a b missing", ":2\r\n"),
        ("ZREM zset b", ":1\r\n"),
        ("MULTI", "+OK\r\n"),
        ("RPUSH list h i", "+QUEUED\r\n"),
        ("LPOP list", "+QUEUED\r\n"),
        ("HDEL hash c", "+QUEUED\r\n"),
        ("EXEC", "*3\r\n:5\r\n$1\r\nd\r\n:1\r\n"),
    ] {
        run(&mut primary, line, reply.as_bytes());
    }
    for question in QUESTIONS {
        wait_until_same(&mut primary, &mut replica, question);
    }
    run(&mut replica, "LRANGE list 0 0", b"*1\r\n$1\r\ne\r\n");

    for line in ["LPOP list 9", "HDEL hash b", "SREM set c", "ZREM zset a c"] {
        answer(&mut primary, line);
    }
    for key in ["list", "hash", "set", "zset"] {
        run(&mut primary, &format!("EXISTS {key}"), b":0\r\n");
        wait_until_same(&mut primary, &mut replica, &format!("EXISTS {key}"));
    }
}
