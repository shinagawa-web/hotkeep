use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, check, expect_seconds_left, on_connection, on_connections,
    request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const CLIENTS: usize = 8;
const ROUNDS: usize = 200;
const PATIENCE: Duration = Duration::from_secs(10);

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

fn increase(connection: &mut Connection, client: usize) {
    let own = format!("own-{client}");
    for _ in 0..ROUNDS {
        for member in ["shared", &own] {
            connection.send(&request(&[
                b"ZINCRBY",
                b"zkeys-clients",
                b"1",
                member.as_bytes(),
            ]));
            for _ in 0..2 {
                while connection.receive_exactly(1) != b"\n" {}
            }
        }
    }
}

#[test]
fn del_and_exists() {
    check(&[
        ("ZADD zkeys-del 1 a 2 b", b":2\r\n"),
        ("SET zkeys-del-string value", OK),
        ("EXISTS zkeys-del zkeys-del zkeys-del-string", b":3\r\n"),
        ("DEL zkeys-del zkeys-del-string zkeys-del", b":2\r\n"),
        ("EXISTS zkeys-del", b":0\r\n"),
        ("ZSCORE zkeys-del a", MISSING),
        ("ZADD zkeys-del 3 c", b":1\r\n"),
        ("ZRANGE zkeys-del 0 -1", &array(&["c"])),
    ]);
}

#[test]
fn changes_keep_the_expiry() {
    on_connection(|connection| {
        run(connection, "ZADD zkeys-ttl 1 a", b":1\r\n");
        run(connection, "TTL zkeys-ttl", b":-1\r\n");
        run(connection, "EXPIRE zkeys-ttl 5000", b":1\r\n");
        expect_seconds_left(connection, "zkeys-ttl", 5000);
        for (line, reply) in [
            ("ZADD zkeys-ttl 2 b 3 c", &b":2\r\n"[..]),
            ("ZADD zkeys-ttl 5 a", b":0\r\n"),
            ("ZADD zkeys-ttl INCR 1 a", b"$1\r\n6\r\n"),
            ("ZINCRBY zkeys-ttl 1 b", b"$1\r\n3\r\n"),
            ("ZREM zkeys-ttl a b", b":2\r\n"),
        ] {
            run(connection, line, reply);
            expect_seconds_left(connection, "zkeys-ttl", 5000);
        }
        run(connection, "ZRANGE zkeys-ttl 0 -1", &array(&["c"]));
    });
}

#[test]
fn the_expiry_goes_with_the_sorted_set() {
    check(&[
        ("ZADD zkeys-again 1 a", b":1\r\n"),
        ("EXPIRE zkeys-again 5000", b":1\r\n"),
        ("ZREM zkeys-again a", b":1\r\n"),
        ("TTL zkeys-again", b":-2\r\n"),
        ("ZADD zkeys-again 1 a", b":1\r\n"),
        ("TTL zkeys-again", b":-1\r\n"),
        ("EXPIRE zkeys-again 5000", b":1\r\n"),
        ("SET zkeys-again value", OK),
        ("TTL zkeys-again", b":-1\r\n"),
    ]);
}

#[test]
fn expiry_in_the_past() {
    check(&[
        ("ZADD zkeys-past 1 a", b":1\r\n"),
        ("EXPIRE zkeys-past 0", b":1\r\n"),
        ("EXISTS zkeys-past", b":0\r\n"),
        ("ZCARD zkeys-past", b":0\r\n"),
    ]);
}

#[test]
fn an_expired_sorted_set_is_missing() {
    let keys =
        ["read", "zadd", "xx", "zincrby", "last"].map(|name| format!("zkeys-expired-{name}"));
    on_connection(|connection| {
        for key in &keys {
            run(connection, &format!("ZADD {key} 1 a 2 b"), b":2\r\n");
        }
        for key in &keys {
            run(connection, &format!("EXPIRE {key} 1"), b":1\r\n");
        }
        wait_until_gone(connection, "zkeys-expired-last");
        for (line, reply) in [
            ("ZCARD zkeys-expired-read", &b":0\r\n"[..]),
            ("ZSCORE zkeys-expired-read a", MISSING),
            ("ZRANK zkeys-expired-read a", MISSING),
            ("ZRANGE zkeys-expired-read 0 -1", b"*0\r\n"),
            ("ZRANGEBYSCORE zkeys-expired-read 0 9", b"*0\r\n"),
            ("ZREM zkeys-expired-read a", b":0\r\n"),
            ("EXISTS zkeys-expired-read", b":0\r\n"),
            ("ZADD zkeys-expired-zadd 5 a", b":1\r\n"),
            ("TTL zkeys-expired-zadd", b":-1\r\n"),
            ("ZRANGE zkeys-expired-zadd 0 -1", &array(&["a"])),
            ("ZADD zkeys-expired-xx XX 5 a", b":0\r\n"),
            ("EXISTS zkeys-expired-xx", b":0\r\n"),
            ("ZINCRBY zkeys-expired-zincrby 5 a", b"$1\r\n5\r\n"),
            ("TTL zkeys-expired-zincrby", b":-1\r\n"),
            ("ZCARD zkeys-expired-zincrby", b":1\r\n"),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 14] = [
        ("ZADD zkeys-inside 1 a 2 b 3 c", b":3\r\n"),
        ("ZADD zkeys-inside INCR 4 a", b"$1\r\n5\r\n"),
        ("ZADD zkeys-inside NX INCR 4 a", MISSING),
        ("ZINCRBY zkeys-inside 0.5 b", b"$3\r\n2.5\r\n"),
        ("ZINCRBY zkeys-inside x b", NOT_A_FLOAT),
        ("ZADD zkeys-inside 7 b 8", SYNTAX),
        ("ZRANK zkeys-inside a", b":2\r\n"),
        ("ZSCORE zkeys-inside a", b"$1\r\n5\r\n"),
        ("ZCARD zkeys-inside", b":3\r\n"),
        ("ZCARD zkeys-inside-string", WRONG_TYPE),
        ("ZRANGE zkeys-inside 0 -1 REV", &array(&["a", "c", "b"])),
        ("ZREM zkeys-inside a none", b":1\r\n"),
        (
            "ZRANGEBYSCORE zkeys-inside 0 9 WITHSCORES",
            &array(&["b", "2.5", "c", "3"]),
        ),
        ("ZRANGE zkeys-inside-missing 0 -1", b"*0\r\n"),
    ];
    on_connection(|connection| {
        run(connection, "SET zkeys-inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*14\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        run(connection, "ZRANGE zkeys-inside 0 -1", &array(&["b", "c"]));
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "ZADD KEY 1",
        "ZREM KEY",
        "ZSCORE KEY",
        "ZCARD KEY a",
        "ZINCRBY KEY 1",
        "ZRANK KEY",
        "ZRANGE KEY 0",
        "ZRANGEBYSCORE KEY 0",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("ZADD zkeys-aborted 1 a", QUEUED),
            (&wrong.replace("KEY", "zkeys-aborted"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS zkeys-aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn zrank_with_too_many_arguments_inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("ZADD zkeys-odd 1 a", QUEUED),
        ("ZRANK zkeys-odd a b c", QUEUED),
        ("ZADD zkeys-odd 2 b", QUEUED),
        (
            "EXEC",
            b"*3\r\n:1\r\n-ERR wrong number of arguments for 'zrank' command\r\n:1\r\n",
        ),
        ("ZCARD zkeys-odd", b":2\r\n"),
    ]);
}

#[test]
fn many_clients_increase_scores() {
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            for (client, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || increase(connection, client));
            }
        });
    });
    let mut members: Vec<_> = (0..CLIENTS)
        .flat_map(|client| [format!("own-{client}"), ROUNDS.to_string()])
        .collect();
    members.extend(["shared".into(), (CLIENTS * ROUNDS).to_string()]);
    check(&[("ZRANGE zkeys-clients 0 -1 WITHSCORES", &array(&members))]);
}
