use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, check, expect_fields, hgetall, on_connection, on_connections, request,
    run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const HGET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'hget' command\r\n";
const HSET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'hset' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const CLIENTS: usize = 8;
const ROUNDS: usize = 200;
const PATIENCE: Duration = Duration::from_secs(10);

fn check_expiry_stays(connection: &mut Connection, key: &str) {
    connection.send(&request(&[b"TTL", key.as_bytes()]));
    let reply = connection.receive_exactly(b":5000\r\n".len());
    let seconds = str::from_utf8(&reply[1..5]).unwrap().parse().unwrap();
    assert!((4000..=5000).contains(&seconds), "{seconds} seconds left");
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if connection.receive_exactly(4) == b":0\r\n" {
            return;
        }
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn del_and_exists() {
    check(&[
        ("HSET keys-del a 1 b 2", b":2\r\n"),
        ("SET keys-del-string value", OK),
        ("EXISTS keys-del keys-del keys-del-string", b":3\r\n"),
        ("DEL keys-del keys-del-string keys-del", b":2\r\n"),
        ("EXISTS keys-del", b":0\r\n"),
        ("HGET keys-del a", MISSING),
        ("HSET keys-del c 3", b":1\r\n"),
        ("HGETALL keys-del", b"*2\r\n$1\r\nc\r\n$1\r\n3\r\n"),
    ]);
}

#[test]
fn changes_keep_the_expiry() {
    on_connection(|connection| {
        run(connection, "HSET keys-ttl a 1", b":1\r\n");
        run(connection, "TTL keys-ttl", b":-1\r\n");
        run(connection, "EXPIRE keys-ttl 5000", b":1\r\n");
        check_expiry_stays(connection, "keys-ttl");
        run(connection, "HSET keys-ttl a 2 b 3", b":1\r\n");
        check_expiry_stays(connection, "keys-ttl");
        run(connection, "HDEL keys-ttl b", b":1\r\n");
        check_expiry_stays(connection, "keys-ttl");
        run(connection, "HINCRBY keys-ttl a 1", b":3\r\n");
        check_expiry_stays(connection, "keys-ttl");
    });
}

#[test]
fn the_expiry_goes_with_the_hash() {
    check(&[
        ("HSET keys-again a 1", b":1\r\n"),
        ("EXPIRE keys-again 5000", b":1\r\n"),
        ("HDEL keys-again a", b":1\r\n"),
        ("TTL keys-again", b":-2\r\n"),
        ("HSET keys-again a 1", b":1\r\n"),
        ("TTL keys-again", b":-1\r\n"),
        ("EXPIRE keys-again 5000", b":1\r\n"),
        ("SET keys-again value", OK),
        ("TTL keys-again", b":-1\r\n"),
    ]);
}

#[test]
fn expiry_in_the_past() {
    check(&[
        ("HSET keys-past a 1", b":1\r\n"),
        ("EXPIRE keys-past 0", b":1\r\n"),
        ("EXISTS keys-past", b":0\r\n"),
        ("HLEN keys-past", b":0\r\n"),
    ]);
}

#[test]
fn an_expired_hash_is_missing() {
    let keys = ["read", "set", "add", "last"].map(|name| format!("keys-expired-{name}"));
    on_connection(|connection| {
        for key in &keys {
            run(connection, &format!("HSET {key} a 1 b 2"), b":2\r\n");
        }
        for key in &keys {
            run(connection, &format!("EXPIRE {key} 1"), b":1\r\n");
        }
        wait_until_gone(connection, "keys-expired-last");
        for (line, reply) in [
            ("HGET keys-expired-read a", MISSING),
            ("HMGET keys-expired-read a", b"*1\r\n$-1\r\n"),
            ("HGETALL keys-expired-read", b"*0\r\n"),
            ("HEXISTS keys-expired-read a", b":0\r\n"),
            ("HLEN keys-expired-read", b":0\r\n"),
            ("HDEL keys-expired-read a", b":0\r\n"),
            ("HSET keys-expired-set b 3 c 4", b":2\r\n"),
            ("TTL keys-expired-set", b":-1\r\n"),
            ("HINCRBY keys-expired-add a 5", b":5\r\n"),
            ("TTL keys-expired-add", b":-1\r\n"),
        ] {
            run(connection, line, reply);
        }
        hgetall(connection, b"keys-expired-set", &[("b", "3"), ("c", "4")]);
        hgetall(connection, b"keys-expired-add", &[("a", "5")]);
    });
}

#[test]
fn inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "SET keys-inside-string value", OK);
        run(connection, "MULTI", OK);
        for line in [
            "HSET keys-inside a 1 b 2 c 3",
            "HINCRBY keys-inside a 5",
            "HDEL keys-inside b",
            "HGET keys-inside a",
            "HMGET keys-inside a b",
            "HEXISTS keys-inside b",
            "HLEN keys-inside",
            "HLEN keys-inside-string",
            "HGETALL keys-inside",
        ] {
            run(connection, line, QUEUED);
        }
        let replies: [&[u8]; 9] = [
            b"*9\r\n:3\r\n",
            b":6\r\n",
            b":1\r\n",
            b"$1\r\n6\r\n",
            b"*2\r\n$1\r\n6\r\n$-1\r\n",
            b":0\r\n",
            b":2\r\n",
            WRONG_TYPE,
            b"*4\r\n",
        ];
        connection.send(&request(&[b"EXEC"]));
        expect_fields(connection, &replies.concat(), &[("a", "6"), ("c", "3")]);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for (wrong, error) in [
        ("HGET keys-aborted", HGET_COUNT),
        ("HSET keys-aborted a", HSET_COUNT),
    ] {
        check(&[
            ("MULTI", OK),
            ("HSET keys-aborted a 1", QUEUED),
            (wrong, error),
            ("EXEC", ABORTED),
            ("EXISTS keys-aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn a_field_without_value_inside_a_transaction() {
    let replies = [b"*2\r\n", HSET_COUNT, b":1\r\n"].concat();
    check(&[
        ("MULTI", OK),
        ("HSET keys-odd a 1 b", QUEUED),
        ("HSET keys-odd c 1", QUEUED),
        ("EXEC", &replies),
        ("HGETALL keys-odd", b"*2\r\n$1\r\nc\r\n$1\r\n1\r\n"),
    ]);
}

#[test]
fn many_clients_add_to_one_field() {
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            for connection in connections {
                scope.spawn(move || {
                    let add = request(&[b"HINCRBY", b"keys-clients", b"sum", b"1"]);
                    for _ in 0..ROUNDS {
                        connection.send(&add);
                        while connection.receive_exactly(1) != b"\n" {}
                    }
                });
            }
        });
    });
    check(&[
        ("HGET keys-clients sum", b"$4\r\n1600\r\n"),
        ("HLEN keys-clients", b":1\r\n"),
    ]);
}
