use std::collections::BTreeSet;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, OK, bulk, check, exchange, expect_members, expect_seconds_left, expect_set, key,
    on_connection, on_connections, request, run,
};

type Members = BTreeSet<Vec<u8>>;

const COMMANDS: [&str; 3] = ["SINTER", "SUNION", "SDIFF"];
const EMPTY: &[u8] = b"*0\r\n";
const EMPTY_SET: &[u8] = b"~0\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const CLIENTS: usize = 8;
const ROUNDS: usize = 100;
const PATIENCE: Duration = Duration::from_secs(10);

fn letters(text: &str) -> Members {
    text.bytes().map(|letter| vec![letter]).collect()
}

fn numbered(name: &str, count: usize) -> Members {
    (0..count).map(|number| key(name, number)).collect()
}

fn add(connection: &mut Connection, key: &str, members: &Members) {
    let mut words = vec![b"SADD", key.as_bytes()];
    words.extend(members.iter().map(Vec::as_slice));
    let reply = format!(":{}\r\n", members.len());
    exchange(connection, &request(&words), reply.as_bytes());
}

fn combine(command: &str, sets: &[&Members]) -> Vec<Vec<u8>> {
    let mut result = sets[0].clone();
    for set in &sets[1..] {
        result = match command {
            "SINTER" => &result & set,
            "SUNION" => &result | set,
            _ => &result - set,
        };
    }
    result.into_iter().collect()
}

fn expect_result(
    connection: &mut Connection,
    line: &str,
    kind: char,
    members: &[impl AsRef<[u8]>],
) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let start = format!("{kind}{}\r\n", members.len());
    expect_members(connection, start.as_bytes(), members);
}

fn expect_stored(connection: &mut Connection, line: &str, members: &[impl AsRef<[u8]>]) {
    let target = line.split(' ').nth(1).unwrap();
    run(
        connection,
        line,
        format!(":{}\r\n", members.len()).as_bytes(),
    );
    expect_set(connection, target.as_bytes(), members);
    let exists = format!(":{}\r\n", usize::from(!members.is_empty()));
    run(connection, &format!("EXISTS {target}"), exists.as_bytes());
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

fn check_letters(prefix: &str, kind: char, prepare: impl FnOnce(&mut Connection)) {
    on_connection(|connection| {
        prepare(connection);
        for (name, members) in [("a", "abcdef"), ("b", "cdefgh"), ("c", "efx"), ("d", "yz")] {
            add(connection, &format!("{prefix}-{name}"), &letters(members));
        }
        for (line, expected) in [
            ("SINTER a", "abcdef"),
            ("SUNION a", "abcdef"),
            ("SDIFF a", "abcdef"),
            ("SINTER a b", "cdef"),
            ("SUNION a b", "abcdefgh"),
            ("SDIFF a b", "ab"),
            ("SDIFF b a", "gh"),
            ("SINTER a b c", "ef"),
            ("SINTER c b a", "ef"),
            ("SUNION a b c d", "abcdefghxyz"),
            ("SDIFF a b c d", "ab"),
            ("SDIFF c d a", "x"),
            ("SINTER a d", ""),
            ("SINTER a b c d", ""),
            ("SDIFF a b a", ""),
            ("SINTER a a", "abcdef"),
            ("SUNION a a", "abcdef"),
            ("SDIFF a a", ""),
            ("SINTER a b a b", "cdef"),
            ("SUNION d d c d", "efxyz"),
            ("SDIFF a c c", "abcd"),
            ("SINTER none", ""),
            ("SUNION none", ""),
            ("SDIFF none", ""),
            ("SINTER a none", ""),
            ("SINTER none a", ""),
            ("SUNION a none", "abcdef"),
            ("SUNION none d", "yz"),
            ("SDIFF a none", "abcdef"),
            ("SDIFF none a", ""),
            ("SDIFF a none c", "abcd"),
            ("SUNION none none", ""),
        ] {
            let line = line.replace(' ', &format!(" {prefix}-"));
            let expected: Vec<_> = letters(expected).into_iter().collect();
            expect_result(connection, &line, kind, &expected);
        }
        run(connection, &format!("EXISTS {prefix}-none"), b":0\r\n");
    });
}

#[test]
fn letters_in_resp2() {
    check_letters("algebra-two", '*', |_| {});
}

#[test]
fn letters_after_hello_3() {
    check_letters("algebra-three", '~', hello_3);
}

#[test]
fn stores_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("SADD hello-a a b", &b":2\r\n"[..]),
            ("SINTERSTORE hello-to hello-a", b":2\r\n"),
            ("SUNIONSTORE hello-to hello-a hello-none", b":2\r\n"),
            ("SDIFFSTORE hello-to hello-a hello-a", b":0\r\n"),
            ("SMEMBERS hello-to", EMPTY_SET),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn small_and_large_sets_mixed() {
    let mut long = numbered("m", 5);
    long.insert(vec![b'v'; 129]);
    let mut heavy = numbered("m", 7);
    heavy.extend((0..30).map(|number| format!("{number:0>100}").into_bytes()));
    let mut mixed = numbered("m", 200);
    mixed.extend((0..200).map(|number| number.to_string().into_bytes()));
    let numbers = |count: usize| (0..count).map(|n| n.to_string().into_bytes()).collect();
    let sets = [
        numbered("m", 10),
        numbered("m", 128),
        numbered("m", 129),
        numbered("m", 1000),
        long,
        heavy,
        mixed,
        numbers(20),
        numbers(1000),
        Members::new(),
    ];
    on_connection(|connection| {
        for (number, set) in sets.iter().enumerate() {
            if !set.is_empty() {
                add(connection, &format!("mixed-{number}"), set);
            }
        }
        for command in COMMANDS {
            for (a, first) in sets.iter().enumerate() {
                for (b, second) in sets.iter().enumerate() {
                    let expected = combine(command, &[first, second]);
                    let line = format!("{command} mixed-{a} mixed-{b}");
                    expect_result(connection, &line, '*', &expected);
                    let line = format!("{command}STORE mixed-to mixed-{a} mixed-{b}");
                    expect_stored(connection, &line, &expected);
                    let c = (a + b) % sets.len();
                    let expected = combine(command, &[first, second, &sets[c]]);
                    let line = format!("{command} mixed-{a} mixed-{b} mixed-{c}");
                    expect_result(connection, &line, '*', &expected);
                }
            }
        }
        for (number, set) in sets.iter().enumerate() {
            let expected: Vec<_> = set.iter().collect();
            expect_set(connection, format!("mixed-{number}").as_bytes(), &expected);
        }
    });
}

#[test]
fn hundreds_of_sets() {
    on_connection(|connection| {
        let names: Vec<_> = (0..300).map(|number| format!("many-{number}")).collect();
        for (number, name) in names.iter().enumerate() {
            run(
                connection,
                &format!("SADD {name} all own-{number}"),
                b":2\r\n",
            );
        }
        let all = names.join(" ");
        let mut every: Vec<_> = (0..300).map(|number| format!("own-{number}")).collect();
        every.push("all".into());
        expect_result(connection, &format!("SINTER {all}"), '*', &["all"]);
        expect_result(connection, &format!("SUNION {all}"), '*', &every);
        expect_result(connection, &format!("SDIFF {all}"), '*', &["own-0"]);
        expect_stored(connection, &format!("SUNIONSTORE many-to {all}"), &every);
    });
}

#[test]
fn binary_and_empty_names_and_members() {
    let every: Vec<u8> = (0..=255).collect();
    let members: [&[u8]; 4] = [&every, b"", b"\0", b"$-1\r\n"];
    on_connection(|connection| {
        let mut add = vec![b"SADD", &every[..]];
        add.extend(members);
        exchange(connection, &request(&add), b":4\r\n");
        exchange(
            connection,
            &request(&[b"SADD", b"", b"", b"\0\0"]),
            b":2\r\n",
        );
        connection.send(&request(&[b"SINTER", &every, b""]));
        expect_members(connection, b"*1\r\n", &[b""]);
        connection.send(&request(&[b"SDIFF", &every, b""]));
        expect_members(connection, b"*3\r\n", &[members[0], members[2], members[3]]);
        let store = request(&[b"SUNIONSTORE", b"", b"", &every]);
        exchange(connection, &store, b":5\r\n");
        let all = [members[0], members[1], members[2], members[3], b"\0\0"];
        expect_set(connection, b"", &all);
    });
}

#[test]
fn small_letters() {
    check(&[
        ("SADD small-a a b", b":2\r\n"),
        ("SADD small-b b B", b":2\r\n"),
        ("sinter small-a small-b", b"*1\r\n$1\r\nb\r\n"),
        ("sDiff small-a small-b", b"*1\r\n$1\r\na\r\n"),
        ("sunion small-none", EMPTY),
        ("sinterstore small-to small-a small-b", b":1\r\n"),
        ("sUnionStore small-to small-a small-b", b":3\r\n"),
        ("sdiffstore small-to small-a small-b", b":1\r\n"),
        ("SMEMBERS small-to", b"*1\r\n$1\r\na\r\n"),
    ]);
}

#[test]
fn store_onto_a_missing_key() {
    on_connection(|connection| {
        add(connection, "missing-a", &letters("abc"));
        add(connection, "missing-b", &letters("bcd"));
        for (command, expected) in
            COMMANDS
                .iter()
                .zip([&["b", "c"][..], &["a", "b", "c", "d"], &["a"]])
        {
            let line = format!("{command}STORE missing-{command} missing-a missing-b");
            expect_stored(connection, &line, expected);
            run(connection, &format!("TTL missing-{command}"), b":-1\r\n");
        }
        expect_set(connection, b"missing-a", &["a", "b", "c"]);
        expect_set(connection, b"missing-b", &["b", "c", "d"]);
    });
}

#[test]
fn store_onto_a_key_of_each_type() {
    on_connection(|connection| {
        add(connection, "types-a", &letters("ab"));
        for command in COMMANDS {
            for (source, expected) in [("types-a", &["a", "b"][..]), ("types-none", &[])] {
                for (make, reply) in [
                    ("SET types-to value", OK),
                    ("HSET types-to f v", b":1\r\n"),
                    ("RPUSH types-to a b c", b":3\r\n"),
                    ("ZADD types-to 1 a", b":1\r\n"),
                    ("SADD types-to x y z", b":3\r\n"),
                ] {
                    run(connection, make, reply);
                    let line = format!("{command}STORE types-to {source}");
                    expect_stored(connection, &line, expected);
                    let deleted = format!(":{}\r\n", usize::from(!expected.is_empty()));
                    run(connection, "DEL types-to", deleted.as_bytes());
                }
            }
        }
    });
}

#[test]
fn store_onto_one_of_the_sources() {
    let sizes = [
        ("small", 10, 20),
        ("large", 1000, 1500),
        ("mixed", 10, 1000),
    ];
    on_connection(|connection| {
        for (name, few, many) in sizes {
            let first = numbered("m", few);
            let mut second = numbered("m", many);
            second.remove(&key("m", 3));
            for command in COMMANDS {
                for target in ["a", "b"] {
                    let [a, b, to] = ["a", "b", target].map(|key| format!("own-{name}-{key}"));
                    run(connection, &format!("SUNIONSTORE {a} none"), b":0\r\n");
                    run(connection, &format!("SUNIONSTORE {b} none"), b":0\r\n");
                    add(connection, &a, &first);
                    add(connection, &b, &second);
                    let expected = combine(command, &[&first, &second]);
                    let line = format!("{command}STORE {to} {a} {b}");
                    expect_stored(connection, &line, &expected);
                    let (other, members) = match target {
                        "a" => (&b, &second),
                        _ => (&a, &first),
                    };
                    let members: Vec<_> = members.iter().collect();
                    expect_set(connection, other.as_bytes(), &members);
                }
            }
        }
    });
}

#[test]
fn store_a_set_onto_itself() {
    on_connection(|connection| {
        for (key, count) in [("self-small", 5), ("self-large", 500)] {
            let members = numbered("m", count);
            add(connection, key, &members);
            let members: Vec<_> = members.iter().collect();
            for line in [
                "SINTERSTORE KEY KEY",
                "SUNIONSTORE KEY KEY",
                "SDIFFSTORE KEY KEY",
                "SINTERSTORE KEY KEY KEY",
                "SUNIONSTORE KEY KEY KEY",
            ] {
                expect_stored(connection, &line.replace("KEY", key), &members);
            }
            let line = "SDIFFSTORE KEY KEY KEY".replace("KEY", key);
            expect_stored(connection, &line, &[""; 0]);
        }
    });
}

#[test]
fn a_stored_set_is_a_copy() {
    on_connection(|connection| {
        for (name, count) in [("small", 5), ("large", 500)] {
            let members = numbered("m", count);
            let [from, to] = ["from", "to"].map(|end| format!("copy-{name}-{end}"));
            add(connection, &from, &members);
            let all: Vec<_> = members.iter().collect();
            for command in COMMANDS {
                expect_stored(connection, &format!("{command}STORE {to} {from}"), &all);
                run(connection, &format!("SADD {to} new"), b":1\r\n");
                run(connection, &format!("SREM {to} m:1 m:2"), b":2\r\n");
                expect_set(connection, from.as_bytes(), &all);
            }
        }
    });
}

#[test]
fn a_store_removes_the_expiry() {
    on_connection(|connection| {
        add(connection, "ttl-a", &letters("ab"));
        run(connection, "EXPIRE ttl-a 5000", b":1\r\n");
        for command in COMMANDS {
            for (make, reply) in [("SADD ttl-to x", &b":1\r\n"[..]), ("SET ttl-to x", OK)] {
                run(connection, make, reply);
                run(connection, "EXPIRE ttl-to 5000", b":1\r\n");
                run(
                    connection,
                    &format!("{command}STORE ttl-to ttl-a"),
                    b":2\r\n",
                );
                run(connection, "TTL ttl-to", b":-1\r\n");
                run(connection, "EXPIRE ttl-to 5000", b":1\r\n");
                run(
                    connection,
                    &format!("{command}STORE ttl-to ttl-to"),
                    b":2\r\n",
                );
                run(connection, "TTL ttl-to", b":-1\r\n");
                run(connection, "EXPIRE ttl-to 5000", b":1\r\n");
                run(
                    connection,
                    &format!("{command}STORE ttl-to none"),
                    b":0\r\n",
                );
                run(connection, "TTL ttl-to", b":-2\r\n");
            }
        }
        expect_seconds_left(connection, "ttl-a", 5000);
    });
}

#[test]
fn a_store_that_fails_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET kept-string value", OK);
        add(connection, "kept-to", &letters("ab"));
        run(connection, "EXPIRE kept-to 5000", b":1\r\n");
        for command in COMMANDS {
            let line = format!("{command}STORE kept-to kept-to kept-string");
            run(connection, &line, WRONG_TYPE);
            expect_seconds_left(connection, "kept-to", 5000);
            expect_set(connection, b"kept-to", &["a", "b"]);
        }
    });
}

#[test]
fn an_expired_source_is_missing() {
    on_connection(|connection| {
        add(connection, "expired-a", &letters("abc"));
        add(connection, "expired-b", &letters("bcd"));
        add(connection, "expired-last", &letters("a"));
        run(connection, "PEXPIRE expired-b 20", b":1\r\n");
        run(connection, "PEXPIRE expired-last 20", b":1\r\n");
        wait_until_gone(connection, "expired-last");
        run(connection, "SINTER expired-a expired-b", EMPTY);
        expect_result(
            connection,
            "SUNION expired-a expired-b",
            '*',
            &["a", "b", "c"],
        );
        expect_result(
            connection,
            "SDIFF expired-a expired-b",
            '*',
            &["a", "b", "c"],
        );
        run(connection, "SUNIONSTORE expired-to expired-b", b":0\r\n");
        run(
            connection,
            "SINTERSTORE expired-a expired-a expired-b",
            b":0\r\n",
        );
        run(connection, "EXISTS expired-a", b":0\r\n");
    });
}

#[test]
fn a_store_is_seen_as_a_whole() {
    let first = numbered("first", 300);
    let second = numbered("second", 300);
    let [one, two] = [&first, &second].map(|set| {
        let mut bulks: Vec<_> = set.iter().map(|member| bulk(member)).collect();
        bulks.sort();
        bulks
    });
    on_connections(3, |connections| {
        add(&mut connections[0], "whole-first", &first);
        add(&mut connections[0], "whole-second", &second);
        run(
            &mut connections[0],
            "SUNIONSTORE whole-to whole-first",
            b":300\r\n",
        );
        let [writer, readers @ ..] = connections else {
            unreachable!()
        };
        scope(|scope| {
            scope.spawn(|| {
                for round in 0..5 * ROUNDS {
                    let command = COMMANDS[round % 3];
                    let source = ["first", "second"][round % 2];
                    let line = format!("{command}STORE whole-to whole-{source}");
                    run(writer, &line, b":300\r\n");
                }
            });
            for reader in readers {
                let (one, two) = (&one, &two);
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        run(reader, "SCARD whole-to", b":300\r\n");
                        reader.send(&request(&[b"SMEMBERS", b"whole-to"]));
                        reader.expect_reply(b"*300\r\n");
                        let mut found: Vec<_> = (0..300).map(|_| read_bulk(reader)).collect();
                        found.sort();
                        assert!(found == *one || found == *two, "a part of a store was seen");
                    }
                });
            }
        });
    });
}

fn read_bulk(connection: &mut Connection) -> Vec<u8> {
    let mut bulk = connection.receive_exactly(4);
    while !bulk.ends_with(b"\r\n") {
        bulk.extend(connection.receive_exactly(1));
    }
    let digits = str::from_utf8(&bulk[1..bulk.len() - 2]).unwrap();
    let length: usize = digits.parse().unwrap();
    bulk.extend(connection.receive_exactly(length + 2));
    bulk
}

#[test]
fn many_clients_store_in_opposite_directions() {
    let names = ["opposite-a", "opposite-b", "opposite-c"];
    on_connections(CLIENTS, |connections| {
        for name in names {
            add(&mut connections[0], name, &numbered(name, 200));
        }
        scope(|scope| {
            for (client, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    let [mut a, mut b, c] = [0, 1, 2].map(|place| names[(client + place) % 3]);
                    if client % 2 == 1 {
                        (a, b) = (b, a);
                    }
                    let store = format!("SUNIONSTORE {a} {a} {b} {c}");
                    let words: Vec<_> = store.split(' ').map(str::as_bytes).collect();
                    for _ in 0..ROUNDS {
                        exchange(connection, &request(&words), b":600\r\n");
                    }
                });
            }
        });
        let all: Vec<_> = names.iter().flat_map(|name| numbered(name, 200)).collect();
        for name in names {
            run(
                &mut connections[0],
                &format!("SINTERSTORE {name} {}", names.join(" ")),
                b":600\r\n",
            );
            expect_set(&mut connections[0], name.as_bytes(), &all);
        }
    });
}
