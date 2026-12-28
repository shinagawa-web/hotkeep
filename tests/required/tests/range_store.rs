use std::thread::scope;
use support::{
    Connection, OK, array, bulk, check, exchange, expect_seconds_left, on_connection, request, run,
};

type Member = (String, &'static str);

const SIZES: [usize; 3] = [10, 60, 600];
const SCORES: [&str; 10] = [
    "-inf", "-2.5", "-1", "0", "0.5", "1", "2", "3.5", "1000", "inf",
];
const CLIENTS: usize = 8;
const ROUNDS: usize = 50;

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn fill(connection: &mut Connection, key: &str, size: usize) -> Vec<Member> {
    let members: Vec<_> = (0..size)
        .map(|number| (format!("m{number:03}"), SCORES[number * 10 / size]))
        .collect();
    let mut line = format!("ZADD {key}");
    for (member, score) in members.iter().rev() {
        line += &format!(" {score} {member}");
    }
    run(connection, &line, &number(size));
    members
}

fn expect_all(connection: &mut Connection, key: &str, members: &[Member]) {
    let words: Vec<_> = members
        .iter()
        .flat_map(|(member, score)| [member.as_str(), score])
        .collect();
    let line = format!("ZRANGE {key} 0 -1 WITHSCORES");
    run(connection, &line, &array(&words));
    run(connection, &format!("ZCARD {key}"), &number(members.len()));
    let (mut requests, mut replies) = (Vec::new(), Vec::new());
    for (rank, (member, score)) in members.iter().enumerate() {
        requests.extend(request(&[b"ZRANK", key.as_bytes(), member.as_bytes()]));
        replies.extend(number(rank));
        requests.extend(request(&[b"ZSCORE", key.as_bytes(), member.as_bytes()]));
        replies.extend(bulk(score.as_bytes()));
    }
    exchange(connection, &requests, &replies);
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

fn set_each_type(connection: &mut Connection, name: &str) -> Vec<String> {
    let keys = ["string", "hash", "list", "set", "zset"].map(|kind| format!("{name}-{kind}"));
    let [string, hash, list, set, zset] = &keys;
    for (line, reply) in [
        (format!("SET {string} value"), OK),
        (format!("HSET {hash} a 1"), b":1\r\n"),
        (format!("RPUSH {list} a"), b":1\r\n"),
        (format!("SADD {set} a"), b":1\r\n"),
        (format!("ZADD {zset} 7 old"), b":1\r\n"),
    ] {
        run(connection, &line, reply);
    }
    for key in &keys {
        run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
    }
    keys.into()
}

#[test]
fn each_option() {
    on_connection(|connection| {
        for size in SIZES {
            let source = format!("store-source-{size}");
            let members = fill(connection, &source, size);
            let tenth = size / 10;
            for (number_of_case, (range, start, end)) in [
                ("0 -1".to_string(), 0, size),
                ("2 4".to_string(), 2, 5),
                ("-3 -1".to_string(), size - 3, size),
                ("0 2 REV".to_string(), size - 3, size),
                ("-3 -2 REV".to_string(), 1, 3),
                ("-inf +inf BYSCORE".to_string(), 0, size),
                ("(-1 1000 BYSCORE".to_string(), 3 * tenth, 9 * tenth),
                ("1000 (-1 BYSCORE REV".to_string(), 3 * tenth, 9 * tenth),
                ("-inf inf BYSCORE LIMIT 2 3".to_string(), 2, 5),
                (
                    "inf -inf REV BYSCORE LIMIT 2 3".to_string(),
                    size - 5,
                    size - 2,
                ),
                ("(-inf inf byscore limit 1 -1".to_string(), tenth + 1, size),
            ]
            .into_iter()
            .enumerate()
            {
                let key = format!("store-to-{size}-{number_of_case}");
                let line = format!("ZRANGESTORE {key} {source} {range}");
                let stored = &members[start..end];
                for _ in 0..2 {
                    run(connection, &line, &number(stored.len()));
                    expect_all(connection, &key, stored);
                }
                run(connection, &format!("TTL {key}"), b":-1\r\n");
            }
            expect_all(connection, &source, &members);
        }
    });
}

#[test]
fn by_name() {
    on_connection(|connection| {
        for size in SIZES {
            let source = format!("store-names-{size}");
            let members: Vec<Member> = (0..size).map(|n| (format!("m{n:03}"), "2.5")).collect();
            let mut line = format!("ZADD {source}");
            for (member, score) in &members {
                line += &format!(" {score} {member}");
            }
            run(connection, &line, &number(size));
            let key = format!("store-names-to-{size}");
            for (range, start, end) in [
                ("- + BYLEX", 0, size),
                ("+ - BYLEX REV", 0, size),
                ("(m002 [m006 BYLEX", 3, 7),
                ("[m006 (m002 REV BYLEX", 3, 7),
                ("- + BYLEX LIMIT 4 2", 4, 6),
                ("+ - BYLEX REV LIMIT 4 2", size - 6, size - 4),
                ("[m004 + BYLEX LIMIT 1 -1", 5, size),
            ] {
                let line = format!("ZRANGESTORE {key} {source} {range}");
                run(connection, &line, &number(end - start));
                expect_all(connection, &key, &members[start..end]);
            }
        }
    });
}

#[test]
fn onto_a_key_of_each_type() {
    on_connection(|connection| {
        for size in SIZES {
            let source = format!("store-type-source-{size}");
            let members = fill(connection, &source, size);
            for key in set_each_type(connection, &format!("store-type-{size}")) {
                let line = format!("ZRANGESTORE {key} {source} 0 -1");
                run(connection, &line, &number(size));
                run(connection, &format!("TYPE {key}"), b"+zset\r\n");
                run(connection, &format!("TTL {key}"), b":-1\r\n");
                expect_all(connection, &key, &members);
            }
        }
    });
}

#[test]
fn an_empty_result_removes_a_key_of_each_type() {
    on_connection(|connection| {
        fill(connection, "store-nothing-source", 10);
        for (case, range) in [
            "store-nothing-source 20 30",
            "store-nothing-source 3 1",
            "store-nothing-source 1 0 BYSCORE",
            "store-nothing-source 0 1 BYSCORE REV",
            "store-nothing-source -inf inf BYSCORE LIMIT 0 0",
            "store-nothing-source -inf inf BYSCORE LIMIT -1 5",
            "store-nothing-source + - BYLEX",
            "store-nothing-missing 0 -1",
            "store-nothing-missing -inf inf BYSCORE",
            "store-nothing-missing - + BYLEX",
        ]
        .into_iter()
        .enumerate()
        {
            for key in set_each_type(connection, &format!("store-nothing-{case}")) {
                let line = format!("ZRANGESTORE {key} {range}");
                run(connection, &line, b":0\r\n");
                run(connection, &format!("EXISTS {key}"), b":0\r\n");
                run(connection, &line, b":0\r\n");
                run(connection, &format!("TTL {key}"), b":-2\r\n");
            }
        }
        run(connection, "ZCARD store-nothing-source", b":10\r\n");
        run(connection, "EXISTS store-nothing-missing", b":0\r\n");
    });
}

#[test]
fn onto_its_own_source() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("store-own-{size}");
            let members = fill(connection, &key, size);
            for (range, start, end) in [
                ("0 -1", 0, size),
                ("1 -1", 1, size),
                ("(-inf inf BYSCORE LIMIT 0 8", size / 10, size / 10 + 8),
            ] {
                run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
                let line = format!("ZRANGESTORE {key} {key} {range}");
                run(connection, &line, &number(end - start));
                run(connection, &format!("TTL {key}"), b":-1\r\n");
                expect_all(connection, &key, &members[start..end]);
            }
            run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
            let line = format!("ZRANGESTORE {key} {key} 9 20");
            run(connection, &line, b":0\r\n");
            run(connection, &format!("EXISTS {key}"), b":0\r\n");
        }
    });
}

#[test]
fn the_source_keeps_its_expiry() {
    on_connection(|connection| {
        let members = fill(connection, "store-expiry", 10);
        run(connection, "EXPIRE store-expiry 5000", b":1\r\n");
        let line = "ZRANGESTORE store-expiry-to store-expiry 0 -1";
        run(connection, line, b":10\r\n");
        run(connection, "TTL store-expiry-to", b":-1\r\n");
        expect_seconds_left(connection, "store-expiry", 5000);
        expect_all(connection, "store-expiry", &members);
    });
}

#[test]
fn an_expired_source_is_missing() {
    check(&[
        ("ZADD store-expired 1 a", b":1\r\n"),
        ("ZADD store-expired-to 1 b", b":1\r\n"),
        ("PEXPIREAT store-expired 1", b":1\r\n"),
        ("ZRANGESTORE store-expired-to store-expired 0 -1", b":0\r\n"),
        ("EXISTS store-expired-to", b":0\r\n"),
    ]);
}

#[test]
fn both_keys_change_on_their_own() {
    on_connection(|connection| {
        for size in SIZES {
            let source = format!("store-apart-{size}");
            let key = format!("store-apart-to-{size}");
            let mut members = fill(connection, &source, size);
            let line = format!("ZRANGESTORE {key} {source} 0 -1");
            run(connection, &line, &number(size));
            run(connection, &format!("ZADD {key} inf z"), b":1\r\n");
            run(connection, &format!("ZREM {source} m000"), b":1\r\n");
            expect_all(connection, &source, &members[1..]);
            members.push(("z".into(), "inf"));
            expect_all(connection, &key, &members);
            run(connection, &format!("DEL {source}"), b":1\r\n");
            expect_all(connection, &key, &members);
        }
    });
}

#[test]
fn a_small_part_of_a_large_set_grows_again() {
    on_connection(|connection| {
        let members = fill(connection, "store-grow", 600);
        let line = "ZRANGESTORE store-grow-to store-grow 0 4";
        run(connection, line, b":5\r\n");
        for (member, score) in &members[5..100] {
            let line = format!("ZADD store-grow-to {score} {member}");
            run(connection, &line, b":1\r\n");
        }
        expect_all(connection, "store-grow-to", &members[..100]);
        let line = "ZRANGESTORE store-grow store-grow-to 90 -1";
        run(connection, line, b":10\r\n");
        expect_all(connection, "store-grow", &members[90..100]);
    });
}

#[test]
fn empty_and_binary_names() {
    on_connection(|connection| {
        let names: [&[u8]; 5] = [b"", b"\0", b"\r\n", b"a", b"\xff"];
        let mut arguments: Vec<&[u8]> = vec![b"ZADD", b"store-\0-binary"];
        for name in names {
            arguments.extend([&b"0"[..], name]);
        }
        exchange(connection, &request(&arguments), b":5\r\n");
        let store = [
            &b"ZRANGESTORE"[..],
            b"store-\xff-binary",
            b"store-\0-binary",
            b"-",
            b"(\xff",
            b"BYLEX",
        ];
        exchange(connection, &request(&store), b":4\r\n");
        let range = request(&[b"ZRANGE", b"store-\xff-binary", b"0", b"-1"]);
        exchange(connection, &range, &array(&names[..4]));
    });
}

#[test]
fn reply_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("ZADD store-hello 1 a 2 b 3 c", &b":3\r\n"[..]),
            (
                "ZRANGESTORE store-hello-to store-hello 3 2 BYSCORE REV",
                b":2\r\n",
            ),
            ("ZRANGE store-hello-to 0 -1", &words("b c")),
            ("ZRANGESTORE store-hello-to store-hello-none 0 1", b":0\r\n"),
            ("EXISTS store-hello-to", b":0\r\n"),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn many_clients_store_in_opposite_directions() {
    on_connection(|connection| {
        let one = fill(connection, "store-opposite-one", 100);
        run(
            connection,
            "ZRANGESTORE store-opposite-two store-opposite-one 0 -1",
            b":100\r\n",
        );
        scope(|scope| {
            for client in 0..CLIENTS {
                scope.spawn(move || {
                    let (to, from) = if client % 2 == 0 {
                        ("store-opposite-one", "store-opposite-two")
                    } else {
                        ("store-opposite-two", "store-opposite-one")
                    };
                    let store = words(&format!("ZRANGESTORE {to} {from} 0 -1"));
                    on_connection(|connection| {
                        for _ in 0..ROUNDS {
                            exchange(connection, &store.repeat(10), &number(100).repeat(10));
                        }
                    });
                });
            }
        });
        expect_all(connection, "store-opposite-one", &one);
        expect_all(connection, "store-opposite-two", &one);
    });
}
