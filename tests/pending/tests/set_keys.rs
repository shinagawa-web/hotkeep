use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, bulk, check, expect_seconds_left, expect_set, on_connection,
    on_connections, request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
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

fn on_every_client<T: Send>(work: impl Fn(&mut Connection, usize) -> T + Sync) -> Vec<T> {
    let mut results = Vec::new();
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            let work = &work;
            let clients: Vec<_> = connections
                .iter_mut()
                .enumerate()
                .map(|(client, connection)| scope.spawn(move || work(connection, client)))
                .collect();
            results.extend(clients.into_iter().map(|client| client.join().unwrap()));
        });
    });
    results
}

fn added(client: usize, round: usize, number: usize) -> Vec<u8> {
    format!("{client}-{round:03}-{number}").into_bytes()
}

fn add_and_pop(connection: &mut Connection, client: usize) -> Vec<Vec<u8>> {
    let (pop, start): (&str, &[u8]) = match client % 2 {
        0 => ("SPOP keys-clients", b""),
        _ => ("SPOP keys-clients 1", b"*1\r\n"),
    };
    let pop: Vec<_> = pop.split(' ').map(str::as_bytes).collect();
    (0..ROUNDS)
        .map(|round| {
            let members = [0, 1].map(|number| added(client, round, number));
            connection.send(&request(&[
                b"SADD",
                b"keys-clients",
                &members[0],
                &members[1],
            ]));
            connection.expect_reply(b":2\r\n");
            connection.send(&request(&pop));
            connection.expect_reply(start);
            connection.receive_exactly(bulk(&members[0]).len())
        })
        .collect()
}

#[test]
fn del_and_exists() {
    check(&[
        ("SADD keys-del a b", b":2\r\n"),
        ("SET keys-del-string value", OK),
        ("EXISTS keys-del keys-del keys-del-string", b":3\r\n"),
        ("DEL keys-del keys-del-string keys-del", b":2\r\n"),
        ("EXISTS keys-del", b":0\r\n"),
        ("SPOP keys-del", MISSING),
        ("SADD keys-del c", b":1\r\n"),
        ("SMEMBERS keys-del", b"*1\r\n$1\r\nc\r\n"),
    ]);
}

#[test]
fn changes_keep_the_expiry() {
    on_connection(|connection| {
        run(connection, "SADD keys-ttl a", b":1\r\n");
        run(connection, "TTL keys-ttl", b":-1\r\n");
        run(connection, "EXPIRE keys-ttl 5000", b":1\r\n");
        expect_seconds_left(connection, "keys-ttl", 5000);
        for (line, reply) in [
            ("SADD keys-ttl b c d e f", &b":5\r\n"[..]),
            ("SADD keys-ttl a", b":0\r\n"),
            ("SREM keys-ttl a b x", b":2\r\n"),
            ("SPOP keys-ttl 0", b"*0\r\n"),
        ] {
            run(connection, line, reply);
            expect_seconds_left(connection, "keys-ttl", 5000);
        }
        for (line, start) in [("SPOP keys-ttl", &b""[..]), ("SPOP keys-ttl 1", b"*1\r\n")] {
            run(connection, line, start);
            connection.receive_exactly(bulk(b"a").len());
            expect_seconds_left(connection, "keys-ttl", 5000);
        }
        run(connection, "SCARD keys-ttl", b":2\r\n");
    });
}

#[test]
fn the_expiry_goes_with_the_set() {
    for (key, last, reply) in [
        ("keys-again-srem", "SREM KEY a", &b":1\r\n"[..]),
        ("keys-again-spop", "SPOP KEY", b"$1\r\na\r\n"),
        ("keys-again-count", "SPOP KEY 5", b"*1\r\n$1\r\na\r\n"),
    ] {
        check(&[
            (&format!("SADD {key} a"), b":1\r\n"),
            (&format!("EXPIRE {key} 5000"), b":1\r\n"),
            (&last.replace("KEY", key), reply),
            (&format!("TTL {key}"), b":-2\r\n"),
            (&format!("SADD {key} a"), b":1\r\n"),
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
        ("SADD keys-past a", b":1\r\n"),
        ("EXPIRE keys-past 0", b":1\r\n"),
        ("EXISTS keys-past", b":0\r\n"),
        ("SCARD keys-past", b":0\r\n"),
    ]);
}

#[test]
fn an_expired_set_is_missing() {
    let keys = ["read", "add", "last"].map(|name| format!("keys-expired-{name}"));
    on_connection(|connection| {
        for key in &keys {
            run(connection, &format!("SADD {key} a b"), b":2\r\n");
        }
        for key in &keys {
            run(connection, &format!("EXPIRE {key} 1"), b":1\r\n");
        }
        wait_until_gone(connection, "keys-expired-last");
        for (line, reply) in [
            ("SCARD keys-expired-read", &b":0\r\n"[..]),
            ("SMEMBERS keys-expired-read", b"*0\r\n"),
            ("SISMEMBER keys-expired-read a", b":0\r\n"),
            ("SREM keys-expired-read a", b":0\r\n"),
            ("SPOP keys-expired-read", MISSING),
            ("SPOP keys-expired-read 2", b"*0\r\n"),
            ("EXISTS keys-expired-read", b":0\r\n"),
            ("SADD keys-expired-add a c", b":2\r\n"),
            ("TTL keys-expired-add", b":-1\r\n"),
        ] {
            run(connection, line, reply);
        }
        expect_set(connection, b"keys-expired-add", &["a", "c"]);
    });
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 16] = [
        ("SADD keys-inside a b a", b":2\r\n"),
        ("SADD keys-inside a", b":0\r\n"),
        ("SISMEMBER keys-inside b", b":1\r\n"),
        ("SREM keys-inside b x", b":1\r\n"),
        ("SISMEMBER keys-inside b", b":0\r\n"),
        ("SMEMBERS keys-inside", b"*1\r\n$1\r\na\r\n"),
        ("SPOP keys-inside x", NOT_A_COUNT),
        ("SPOP keys-inside", b"$1\r\na\r\n"),
        ("SPOP keys-inside", MISSING),
        ("SPOP keys-inside 2", b"*0\r\n"),
        ("SCARD keys-inside", b":0\r\n"),
        ("SADD keys-inside c", b":1\r\n"),
        ("SPOP keys-inside 2", b"*1\r\n$1\r\nc\r\n"),
        ("SCARD keys-inside-string", WRONG_TYPE),
        ("SADD keys-inside d e", b":2\r\n"),
        ("SCARD keys-inside", b":2\r\n"),
    ];
    on_connection(|connection| {
        run(connection, "SET keys-inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*16\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        expect_set(connection, b"keys-inside", &["d", "e"]);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "SADD KEY",
        "SREM KEY",
        "SMEMBERS KEY a",
        "SISMEMBER KEY",
        "SCARD KEY a",
        "SPOP",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("SADD keys-aborted a", QUEUED),
            (&wrong.replace("KEY", "keys-aborted"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS keys-aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn too_many_arguments_inside_a_transaction() {
    for (key, wrong) in [
        ("keys-odd-spop", "SPOP KEY 1 2"),
        ("keys-odd-sismember", "SISMEMBER KEY a b"),
    ] {
        check(&[
            ("MULTI", OK),
            (&format!("SADD {key} a"), QUEUED),
            (&wrong.replace("KEY", key), QUEUED),
            (&format!("SADD {key} b"), QUEUED),
            ("EXEC", b"*3\r\n:1\r\n-ERR syntax error\r\n:1\r\n"),
            (&format!("SCARD {key}"), b":2\r\n"),
        ]);
    }
}

#[test]
fn many_clients_add_and_pop() {
    let mut received = on_every_client(add_and_pop).concat();
    let left = CLIENTS * ROUNDS;
    let length = bulk(&added(0, 0, 0)).len();
    on_connection(|connection| {
        let count = format!(":{left}\r\n");
        run(connection, "SCARD keys-clients", count.as_bytes());
        connection.send(&request(&[b"SMEMBERS", b"keys-clients"]));
        connection.expect_reply(format!("*{left}\r\n").as_bytes());
        received.extend((0..left).map(|_| connection.receive_exactly(length)));
    });
    let mut expected = Vec::new();
    for client in 0..CLIENTS {
        for round in 0..ROUNDS {
            expected.extend([0, 1].map(|number| bulk(&added(client, round, number))));
        }
    }
    expected.sort();
    received.sort();
    assert!(expected == received, "members are lost or doubled");
}

#[test]
fn many_clients_add_and_remove_equal_members() {
    let changes = on_every_client(|connection, client| {
        let mut change = 0;
        for round in 0..ROUNDS {
            for (command, sign) in [("SADD", 1), ("SREM", -1)] {
                let member = (round * (client + 1) % 7).to_string();
                connection.send(&request(&[
                    command.as_bytes(),
                    b"keys-equal",
                    member.as_bytes(),
                ]));
                match &connection.receive_exactly(4)[..] {
                    b":1\r\n" => change += sign,
                    reply => assert_eq!(reply, b":0\r\n"),
                }
            }
        }
        change
    });
    let left: i32 = changes.iter().sum();
    check(&[("SCARD keys-equal", format!(":{left}\r\n").as_bytes())]);
}
