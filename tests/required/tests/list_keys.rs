use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, bulk, check, expect_list, expect_seconds_left, on_connection,
    on_connections, request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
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

fn pushed(client: usize, round: usize, number: usize) -> Vec<u8> {
    format!("{client}-{round:03}-{number}").into_bytes()
}

fn push_and_pop(connection: &mut Connection, client: usize) -> Vec<Vec<u8>> {
    let [push, pop]: [&[u8]; 2] = match client % 4 {
        0 => [b"RPUSH", b"LPOP"],
        1 => [b"LPUSH", b"RPOP"],
        2 => [b"RPUSH", b"RPOP"],
        _ => [b"LPUSH", b"LPOP"],
    };
    (0..ROUNDS)
        .map(|round| {
            let values = [0, 1].map(|number| pushed(client, round, number));
            connection.send(&request(&[push, b"keys-clients", &values[0], &values[1]]));
            while connection.receive_exactly(1) != b"\n" {}
            connection.send(&request(&[pop, b"keys-clients"]));
            connection.receive_exactly(bulk(&values[0]).len())
        })
        .collect()
}

#[test]
fn del_and_exists() {
    check(&[
        ("RPUSH keys-del a b", b":2\r\n"),
        ("SET keys-del-string value", OK),
        ("EXISTS keys-del keys-del keys-del-string", b":3\r\n"),
        ("DEL keys-del keys-del-string keys-del", b":2\r\n"),
        ("EXISTS keys-del", b":0\r\n"),
        ("LPOP keys-del", MISSING),
        ("RPUSH keys-del c", b":1\r\n"),
        ("LRANGE keys-del 0 -1", &array(&["c"])),
    ]);
}

#[test]
fn changes_keep_the_expiry() {
    on_connection(|connection| {
        run(connection, "RPUSH keys-ttl a", b":1\r\n");
        run(connection, "TTL keys-ttl", b":-1\r\n");
        run(connection, "EXPIRE keys-ttl 5000", b":1\r\n");
        expect_seconds_left(connection, "keys-ttl", 5000);
        for (line, reply) in [
            ("RPUSH keys-ttl b c d e f", &b":6\r\n"[..]),
            ("LPUSH keys-ttl z y", b":8\r\n"),
            ("LPOP keys-ttl", b"$1\r\ny\r\n"),
            ("RPOP keys-ttl", b"$1\r\nf\r\n"),
            ("LPOP keys-ttl 1", &array(&["z"])),
            ("RPOP keys-ttl 1", &array(&["e"])),
            ("LTRIM keys-ttl 1 2", OK),
        ] {
            run(connection, line, reply);
            expect_seconds_left(connection, "keys-ttl", 5000);
        }
        expect_list(connection, b"keys-ttl", &["b", "c"]);
    });
}

#[test]
fn the_expiry_goes_with_the_list() {
    let popped = array(&["a"]);
    for (key, last, reply) in [
        ("keys-again-lpop", "LPOP KEY", &b"$1\r\na\r\n"[..]),
        ("keys-again-rpop", "RPOP KEY 5", &popped),
        ("keys-again-ltrim", "LTRIM KEY 1 0", OK),
    ] {
        check(&[
            (&format!("RPUSH {key} a"), b":1\r\n"),
            (&format!("EXPIRE {key} 5000"), b":1\r\n"),
            (&last.replace("KEY", key), reply),
            (&format!("TTL {key}"), b":-2\r\n"),
            (&format!("RPUSH {key} a"), b":1\r\n"),
            (&format!("TTL {key}"), b":-1\r\n"),
            (&format!("EXPIRE {key} 5000"), b":1\r\n"),
            (&format!("SET {key} value"), OK),
            (&format!("TTL {key}"), b":-1\r\n"),
        ]);
    }
}

#[test]
fn expiry_in_the_past() {
    check(&[
        ("RPUSH keys-past a", b":1\r\n"),
        ("EXPIRE keys-past 0", b":1\r\n"),
        ("EXISTS keys-past", b":0\r\n"),
        ("LLEN keys-past", b":0\r\n"),
    ]);
}

#[test]
fn an_expired_list_is_missing() {
    let keys = ["read", "lpush", "rpush", "last"].map(|name| format!("keys-expired-{name}"));
    on_connection(|connection| {
        for key in &keys {
            run(connection, &format!("RPUSH {key} a b"), b":2\r\n");
        }
        for key in &keys {
            run(connection, &format!("EXPIRE {key} 1"), b":1\r\n");
        }
        wait_until_gone(connection, "keys-expired-last");
        for (line, reply) in [
            ("LLEN keys-expired-read", &b":0\r\n"[..]),
            ("LRANGE keys-expired-read 0 -1", b"*0\r\n"),
            ("LINDEX keys-expired-read 0", MISSING),
            ("LPOP keys-expired-read", MISSING),
            ("RPOP keys-expired-read 2", b"*-1\r\n"),
            ("LTRIM keys-expired-read 0 -1", OK),
            ("EXISTS keys-expired-read", b":0\r\n"),
            ("LPUSH keys-expired-lpush c d", b":2\r\n"),
            ("TTL keys-expired-lpush", b":-1\r\n"),
            ("RPUSH keys-expired-rpush c d", b":2\r\n"),
            ("TTL keys-expired-rpush", b":-1\r\n"),
        ] {
            run(connection, line, reply);
        }
        expect_list(connection, b"keys-expired-lpush", &["d", "c"]);
        expect_list(connection, b"keys-expired-rpush", &["c", "d"]);
    });
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 12] = [
        ("RPUSH keys-inside b c d e", b":4\r\n"),
        ("LPUSH keys-inside a", b":5\r\n"),
        ("LPOP keys-inside", b"$1\r\na\r\n"),
        ("RPOP keys-inside 2", &array(&["e", "d"])),
        ("LPOP keys-inside-missing 2", b"*-1\r\n"),
        ("LLEN keys-inside", b":2\r\n"),
        ("LLEN keys-inside-string", WRONG_TYPE),
        ("LINDEX keys-inside -1", b"$1\r\nc\r\n"),
        ("LTRIM keys-inside x 1", NOT_A_NUMBER),
        ("LRANGE keys-inside 0 -1", &array(&["b", "c"])),
        ("LTRIM keys-inside 1 -1", OK),
        ("LRANGE keys-inside 0 -1", &array(&["c"])),
    ];
    on_connection(|connection| {
        run(connection, "SET keys-inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*12\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        expect_list(connection, b"keys-inside", &["c"]);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "LPUSH KEY",
        "RPUSH KEY",
        "LPOP",
        "RPOP",
        "LLEN KEY 1",
        "LRANGE KEY 0",
        "LINDEX KEY",
        "LTRIM KEY 0",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("RPUSH keys-aborted a", QUEUED),
            (&wrong.replace("KEY", "keys-aborted"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS keys-aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn a_pop_with_too_many_arguments_inside_a_transaction() {
    for name in ["lpop", "rpop"] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        let key = format!("keys-odd-{name}");
        let replies = format!("*3\r\n:1\r\n{error}:2\r\n");
        check(&[
            (name, error.as_bytes()),
            ("MULTI", OK),
            (&format!("RPUSH {key} a"), QUEUED),
            (&format!("{name} {key} 1 2"), QUEUED),
            (&format!("RPUSH {key} b"), QUEUED),
            ("EXEC", replies.as_bytes()),
            (&format!("LRANGE {key} 0 -1"), &array(&["a", "b"])),
        ]);
    }
}

#[test]
fn many_clients_push_and_pop() {
    let mut received = Vec::new();
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            let clients: Vec<_> = connections
                .iter_mut()
                .enumerate()
                .map(|(client, connection)| scope.spawn(move || push_and_pop(connection, client)))
                .collect();
            for client in clients {
                received.extend(client.join().unwrap());
            }
        });
    });
    let left = CLIENTS * ROUNDS;
    let length = bulk(&pushed(0, 0, 0)).len();
    on_connection(|connection| {
        let count = format!(":{left}\r\n");
        run(connection, "LLEN keys-clients", count.as_bytes());
        connection.send(&request(&[b"LRANGE", b"keys-clients", b"0", b"-1"]));
        connection.expect_reply(format!("*{left}\r\n").as_bytes());
        received.extend((0..left).map(|_| connection.receive_exactly(length)));
    });
    let mut expected = Vec::new();
    for client in 0..CLIENTS {
        for round in 0..ROUNDS {
            expected.extend([0, 1].map(|number| bulk(&pushed(client, round, number))));
        }
    }
    expected.sort();
    received.sort();
    assert!(expected == received, "values are lost or doubled");
}
