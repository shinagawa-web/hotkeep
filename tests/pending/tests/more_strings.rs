use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const OTHER: &[u8] = b"$5\r\nother\r\n";
const MSET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'mset' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const LARGE: usize = 300_000;
const MANY: usize = 1000;
const CLIENTS: usize = 4;
const RACES: usize = 200;

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if connection.receive_exactly(ZERO.len()) == ZERO {
            break;
        }
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn expired(connection: &mut Connection, key: &str) {
    run(connection, &format!("SET {key} old PX 1"), OK);
    run(connection, &format!("SET {key}-later old PX 5"), OK);
    wait_until_gone(connection, &format!("{key}-later"));
}

fn create_other_types(connection: &mut Connection, name: &str) {
    for command in [
        format!("HSET {name}-hash a 1"),
        format!("RPUSH {name}-list a"),
        format!("SADD {name}-set a"),
        format!("ZADD {name}-sorted 1 a"),
    ] {
        run(connection, &command, ONE);
    }
}

fn check_other_types(connection: &mut Connection, name: &str) {
    for (command, reply) in [
        (format!("HGET {name}-hash a"), bulk(b"1")),
        (format!("LINDEX {name}-list 0"), bulk(b"a")),
        (format!("SISMEMBER {name}-set a"), ONE.to_vec()),
        (format!("ZSCORE {name}-sorted a"), bulk(b"1")),
    ] {
        run(connection, &command, &reply);
    }
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn mset_one_pair() {
    check(&[
        ("MSET mset-one value", OK),
        ("GET mset-one", VALUE),
        ("TTL mset-one", NO_EXPIRY),
        ("mset mset-one other", OK),
        ("GET mset-one", OTHER),
        ("MsEt mset-one value", OK),
        ("GET mset-one", VALUE),
    ]);
}

#[test]
fn mset_several_pairs() {
    check(&[
        ("SET mset-b old", OK),
        ("MSET mset-a 1 mset-b 22 mset-c 333", OK),
        (
            "MGET mset-a mset-b mset-c mset-d",
            b"*4\r\n$1\r\n1\r\n$2\r\n22\r\n$3\r\n333\r\n$-1\r\n",
        ),
        ("INCR mset-a", b":2\r\n"),
    ]);
}

#[test]
fn mset_many_pairs() {
    let words: Vec<_> = (0..MANY)
        .flat_map(|number| [format!("mset-many-{number}"), format!("value {number}")])
        .collect();
    let mut arguments: Vec<&[u8]> = vec![b"MSET"];
    arguments.extend(words.iter().map(String::as_bytes));
    on_connection(|connection| {
        exchange(connection, &request(&arguments), OK);
        for pair in words.chunks(2) {
            get(connection, pair[0].as_bytes(), &bulk(pair[1].as_bytes()));
        }
    });
}

#[test]
fn mset_the_same_key_twice() {
    check(&[
        ("MSET mset-twice first mset-between 1 mset-twice value", OK),
        ("GET mset-twice", VALUE),
        ("GET mset-between", b"$1\r\n1\r\n"),
        ("MSET mset-twice value mset-twice other", OK),
        ("GET mset-twice", OTHER),
        ("DEL mset-twice", ONE),
        ("GET mset-twice", MISSING),
    ]);
}

#[test]
fn mset_with_a_missing_value() {
    check(&[
        ("SET mset-odd value", OK),
        ("MSET mset-odd", MSET_COUNT),
        ("MSET mset-odd other mset-odd-2", MSET_COUNT),
        (
            "MSET mset-odd other mset-odd-2 other mset-odd-3",
            MSET_COUNT,
        ),
        ("GET mset-odd", VALUE),
        ("EXISTS mset-odd-2 mset-odd-3", ZERO),
    ]);
}

#[test]
fn mset_empty_binary_and_large_values() {
    let every: Vec<u8> = (0..=255).collect();
    let large = vec![b'v'; LARGE];
    let words: [&[u8]; 7] = [b"MSET", b"", &every, &every, b"", b"mset-large", &large];
    on_connection(|connection| {
        exchange(connection, &request(&words), OK);
        get(connection, b"", &bulk(&every));
        get(connection, &every, &bulk(b""));
        get(connection, b"mset-large", &bulk(&large));
    });
}

#[test]
fn mset_replaces_other_types() {
    on_connection(|connection| {
        create_other_types(connection, "mset");
        run(
            connection,
            "MSET mset-hash value mset-list value mset-set value mset-sorted value",
            OK,
        );
        for key in ["mset-hash", "mset-list", "mset-set", "mset-sorted"] {
            get(connection, key.as_bytes(), VALUE);
        }
    });
}

#[test]
fn mset_removes_the_expiry() {
    check(&[
        ("SET mset-expiry old EX 5000", OK),
        ("RPUSH mset-expiry-list a", ONE),
        ("EXPIRE mset-expiry-list 5000", ONE),
        ("MSET mset-expiry value mset-expiry-list other", OK),
        ("TTL mset-expiry", NO_EXPIRY),
        ("TTL mset-expiry-list", NO_EXPIRY),
        ("GET mset-expiry", VALUE),
        ("GET mset-expiry-list", OTHER),
    ]);
}

#[test]
fn mset_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "mset-expired");
        run(connection, "MSET mset-expired value", OK);
        run(connection, "GET mset-expired", VALUE);
        run(connection, "TTL mset-expired", NO_EXPIRY);
    });
}

#[test]
fn setnx_a_missing_and_a_present_key() {
    check(&[
        ("SETNX setnx value", ONE),
        ("GET setnx", VALUE),
        ("TTL setnx", NO_EXPIRY),
        ("SETNX setnx other", ZERO),
        ("setnx setnx other", ZERO),
        ("GET setnx", VALUE),
        ("DEL setnx", ONE),
        ("SeTnX setnx other", ONE),
        ("GET setnx", OTHER),
    ]);
}

#[test]
fn setnx_empty_binary_and_large_values() {
    let every: Vec<u8> = (0..=255).rev().collect();
    let large = vec![b'v'; LARGE];
    on_connection(|connection| {
        for (key, value) in [
            (b"setnx-empty".as_slice(), b"".as_slice()),
            (&every, &every),
            (b"setnx-large", &large),
        ] {
            exchange(connection, &request(&[b"SETNX", key, value]), ONE);
            exchange(connection, &request(&[b"SETNX", key, b"other"]), ZERO);
            get(connection, key, &bulk(value));
        }
    });
}

#[test]
fn setnx_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "setnx-expired");
        run(connection, "SETNX setnx-expired value", ONE);
        run(connection, "GET setnx-expired", VALUE);
        run(connection, "TTL setnx-expired", NO_EXPIRY);
    });
}

#[test]
fn setnx_keeps_other_types() {
    on_connection(|connection| {
        create_other_types(connection, "setnx");
        for kind in ["hash", "list", "set", "sorted"] {
            run(connection, &format!("SETNX setnx-{kind} value"), ZERO);
        }
        check_other_types(connection, "setnx");
    });
}

#[test]
fn setnx_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET setnx-expiry value EX 5000", OK);
        run(connection, "SETNX setnx-expiry other", ZERO);
        run(connection, "GET setnx-expiry", VALUE);
        expect_seconds_left(connection, "setnx-expiry", 5000);
    });
}

#[test]
fn setnx_by_several_clients_at_once() {
    let done: usize = scope(|scope| {
        let clients: Vec<_> = (0..CLIENTS)
            .map(|client| {
                scope.spawn(move || {
                    let mut done = 0;
                    on_connection(|connection| {
                        for race in 0..RACES {
                            let key = format!("setnx-race-{race}");
                            let value = client.to_string();
                            let words = [b"SETNX", key.as_bytes(), value.as_bytes()];
                            connection.send(&request(&words));
                            let set = connection.receive_exactly(ONE.len()) == ONE;
                            if set {
                                get(connection, key.as_bytes(), &bulk(value.as_bytes()));
                                done += 1;
                            }
                        }
                    });
                    done
                })
            })
            .collect();
        clients
            .into_iter()
            .map(|client| client.join().unwrap())
            .sum()
    });
    assert_eq!(done, RACES);
}

#[test]
fn getdel_a_present_and_a_missing_key() {
    check(&[
        ("GETDEL getdel", MISSING),
        ("SET getdel value", OK),
        ("GETDEL getdel", VALUE),
        ("EXISTS getdel", ZERO),
        ("GETDEL getdel", MISSING),
        ("SET getdel other", OK),
        ("getdel getdel", OTHER),
        ("GET getdel", MISSING),
    ]);
}

#[test]
fn getdel_numbers_empty_binary_and_large_values() {
    let every: Vec<u8> = (0..=255).collect();
    let large = vec![b'v'; LARGE];
    on_connection(|connection| {
        run(connection, "INCRBY getdel-number 12345", b":12345\r\n");
        run(connection, "GETDEL getdel-number", b"$5\r\n12345\r\n");
        for value in [b"".as_slice(), &every, &large] {
            let set = request(&[b"SET", b"getdel-value", value]);
            exchange(connection, &set, OK);
            run(connection, "GETDEL getdel-value", &bulk(value));
            run(connection, "GETDEL getdel-value", MISSING);
        }
    });
}

#[test]
fn getdel_keeps_other_types() {
    on_connection(|connection| {
        create_other_types(connection, "getdel");
        for kind in ["hash", "list", "set", "sorted"] {
            run(connection, &format!("GETDEL getdel-{kind}"), WRONG_TYPE);
        }
        check_other_types(connection, "getdel");
    });
}

#[test]
fn getdel_removes_the_expiry() {
    check(&[
        ("SET getdel-expiry value EX 5000", OK),
        ("GETDEL getdel-expiry", VALUE),
        ("TTL getdel-expiry", b":-2\r\n"),
        ("SETNX getdel-expiry other", ONE),
        ("TTL getdel-expiry", NO_EXPIRY),
    ]);
}

#[test]
fn getdel_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "getdel-expired");
        run(connection, "GETDEL getdel-expired", MISSING);
    });
}

#[test]
fn getdel_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "GETDEL getdel-hello", b"_\r\n");
        run(connection, "MSET getdel-hello value", OK);
        run(connection, "GETDEL getdel-hello", VALUE);
        run(connection, "GETDEL getdel-hello", b"_\r\n");
    });
}

#[test]
fn seen_by_another_client() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "MSET seen-1 value seen-2 other", OK);
        run(second, "GET seen-2", OTHER);
        run(second, "SETNX seen-1 other", ZERO);
        run(second, "GETDEL seen-1", VALUE);
        run(first, "SETNX seen-1 other", ONE);
        run(second, "GET seen-1", OTHER);
    });
}

#[test]
fn inline_and_in_one_piece() {
    let requests = b"MSET inline-1 value \"inline 2\" \"a b\"\r\n\
        SETNX inline-1 other\r\nSETNX inline-3 \"\"\r\n\
        GETDEL \"inline 2\"\r\nGETDEL inline-1\r\nGETDEL inline-1\r\nGETDEL inline-3\r\n";
    let replies = [
        OK,
        ZERO,
        ONE,
        b"$3\r\na b\r\n",
        VALUE,
        MISSING,
        b"$0\r\n\r\n",
    ];
    on_connection(|connection| exchange(connection, requests, &replies.concat()));
}
