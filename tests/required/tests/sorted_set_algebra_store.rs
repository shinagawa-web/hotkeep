use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::scope;
use support::{
    Connection, MISSING, OK, array, check, exchange, expect_seconds_left, on_connection,
    on_connections, request, run,
};

const COMMANDS: [&str; 3] = ["ZUNIONSTORE", "ZINTERSTORE", "ZDIFFSTORE"];
const EMPTY: &[u8] = b"*0\r\n";
const SIZES: [usize; 4] = [5, 64, 65, 500];
const MAKE: [(&str, &[u8]); 6] = [
    ("SET KEY value", OK),
    ("HSET KEY f v", b":1\r\n"),
    ("RPUSH KEY a b c", b":3\r\n"),
    ("SADD KEY x y z", b":3\r\n"),
    ("ZADD KEY 7 x 8 y", b":2\r\n"),
    ("DEL KEY", b":0\r\n"),
];
const CLIENTS: usize = 8;
const ROUNDS: usize = 100;

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn fill(connection: &mut Connection, key: &str, size: usize, score: usize) {
    let mut line = format!("ZADD {key}");
    for member in 0..size {
        line += &format!(" {score} m{member:03}");
    }
    run(connection, &line, &number(size));
}

fn same_scores(size: usize, score: usize) -> Vec<u8> {
    let pairs: Vec<_> = (0..size)
        .flat_map(|member| [format!("m{member:03}"), score.to_string()])
        .collect();
    array(&pairs)
}

fn expect_stored(connection: &mut Connection, line: &str, expected: &str) {
    let target = line.split(' ').nth(1).unwrap();
    let pairs: Vec<_> = expected.split_whitespace().collect();
    run(connection, line, &number(pairs.len() / 2));
    let range = format!("ZRANGE {target} 0 -1 WITHSCORES");
    run(connection, &range, &words(expected));
    let exists = number(usize::from(!pairs.is_empty()));
    run(connection, &format!("EXISTS {target}"), &exists);
    for (rank, pair) in pairs.chunks(2).enumerate() {
        let line = format!("ZRANK {target} {}", pair[0]);
        run(connection, &line, &number(rank));
    }
}

#[test]
fn store_onto_a_missing_key() {
    on_connection(|connection| {
        run(connection, "ZADD zmissing-a 1 a 2 b 3 c", b":3\r\n");
        run(connection, "ZADD zmissing-b 10 b 20 c 5 d", b":3\r\n");
        run(connection, "SADD zmissing-s a d", b":2\r\n");
        for (number, (line, expected)) in [
            ("ZUNIONSTORE @to 2 @a @b", "a 1 d 5 b 12 c 23"),
            ("ZINTERSTORE @to 2 @a @b", "b 12 c 23"),
            ("ZDIFFSTORE @to 2 @a @b", "a 1"),
            ("ZUNIONSTORE @to 1 @a", "a 1 b 2 c 3"),
            ("ZUNIONSTORE @to 1 @s", "a 1 d 1"),
            ("ZDIFFSTORE @to 2 @a @s", "b 2 c 3"),
            ("ZDIFFSTORE @to 2 @s @a", "d 1"),
            ("ZINTERSTORE @to 2 @s @a WEIGHTS 4 1", "a 5"),
            (
                "ZUNIONSTORE @to 2 @a @b WEIGHTS 2 0.5 AGGREGATE MIN",
                "a 2 d 2.5 b 4 c 6",
            ),
            (
                "ZINTERSTORE @to 2 @a @b AGGREGATE MAX WEIGHTS 1 -1",
                "b 2 c 3",
            ),
            ("ZUNIONSTORE @to 2 @a @b AGGREGATE SUM", "a 1 d 5 b 12 c 23"),
            ("zunionstore @to 1 @a weights -1", "c -3 b -2 a -1"),
            ("ZUNIONSTORE @to 1 @a WEIGHTS inf", "a inf b inf c inf"),
        ]
        .into_iter()
        .enumerate()
        {
            let to = format!("zmissing-to-{number}");
            let line = line.replace("@to", &to).replace('@', "zmissing-");
            expect_stored(connection, &line, expected);
            run(connection, &format!("TTL {to}"), b":-1\r\n");
        }
        let range = "ZRANGE zmissing-a 0 -1 WITHSCORES";
        run(connection, range, &words("a 1 b 2 c 3"));
    });
}

#[test]
fn store_onto_a_key_of_each_type() {
    on_connection(|connection| {
        run(connection, "ZADD ztypes-a 1 a 2 b", b":2\r\n");
        for command in COMMANDS {
            for (source, expected) in [("ztypes-a", "a 1 b 2"), ("ztypes-none", "")] {
                for (make, reply) in MAKE {
                    run(connection, &make.replace("KEY", "ztypes-to"), reply);
                    let line = format!("{command} ztypes-to 1 {source}");
                    expect_stored(connection, &line, expected);
                    let deleted = number(usize::from(!expected.is_empty()));
                    run(connection, "DEL ztypes-to", &deleted);
                }
            }
        }
    });
}

#[test]
fn a_stored_key_is_a_sorted_set() {
    check(&[
        ("SADD zplain-a a b", b":2\r\n"),
        ("ZUNIONSTORE zplain-to 1 zplain-a", b":2\r\n"),
        ("TYPE zplain-to", b"+zset\r\n"),
        ("ZADD zplain-to 0 b 5 c", b":1\r\n"),
        ("ZRANGE zplain-to 0 -1 WITHSCORES", &words("b 0 a 1 c 5")),
        ("ZDIFFSTORE zplain-a 1 zplain-a", b":2\r\n"),
        ("TYPE zplain-a", b"+zset\r\n"),
        ("ZSCORE zplain-a a", b"$1\r\n1\r\n"),
    ]);
}

#[test]
fn store_onto_one_of_the_sources() {
    on_connection(|connection| {
        for (number, (line, expected)) in [
            ("ZUNIONSTORE A 2 A B", "a 1 b 12 c 20"),
            ("ZUNIONSTORE A 2 B A", "a 1 b 12 c 20"),
            ("ZINTERSTORE A 2 A B", "b 12"),
            ("ZINTERSTORE B 2 A B", "b 12"),
            ("ZDIFFSTORE A 2 A B", "a 1"),
            ("ZDIFFSTORE B 2 A B", "a 1"),
            ("ZUNIONSTORE A 1 A", "a 1 b 2"),
            ("ZUNIONSTORE A 2 A A", "a 2 b 4"),
            ("ZDIFFSTORE A 2 A A", ""),
            ("ZINTERSTORE A 1 A WEIGHTS -1", "b -2 a -1"),
        ]
        .into_iter()
        .enumerate()
        {
            let line = line
                .replace(" A", &format!(" zown-{number}-a"))
                .replace(" B", &format!(" zown-{number}-b"));
            let add = format!("ZADD zown-{number}-a 1 a 2 b");
            run(connection, &add, b":2\r\n");
            let add = format!("ZADD zown-{number}-b 10 b 20 c");
            run(connection, &add, b":2\r\n");
            expect_stored(connection, &line, expected);
        }
    });
}

#[test]
fn store_of_small_and_large_onto_each_other() {
    on_connection(|connection| {
        for (one, a) in SIZES.into_iter().enumerate() {
            for (other, b) in SIZES.into_iter().enumerate() {
                let (first, second) = (format!("zsizes-{one}-{other}"), "zsizes-second");
                let least = a.min(b);
                fill(connection, &first, a, 1);
                fill(connection, second, b, 2);
                let range = format!("ZRANGE {first} 0 -1 WITHSCORES");
                let line = format!("ZINTERSTORE {first} 2 {first} {second}");
                run(connection, &line, &number(least));
                run(connection, &range, &same_scores(least, 3));
                let line = format!("ZUNIONSTORE {first} 2 {first} {second} AGGREGATE MAX");
                run(connection, &line, &number(b));
                let line = format!("ZUNIONSTORE {first} 2 {first} {second} AGGREGATE MIN");
                run(connection, &line, &number(b));
                run(connection, &range, &same_scores(b, 2));
                let line = format!("ZADD {first} 9 zz");
                run(connection, &line, b":1\r\n");
                let line = format!("ZDIFFSTORE {first} 2 {first} {second}");
                run(connection, &line, b":1\r\n");
                run(connection, &range, &words("zz 9"));
                let line = format!("ZDIFFSTORE {second} 2 {second} {first}");
                run(connection, &line, &number(b));
                let range = format!("ZRANGE {second} 0 -1 WITHSCORES");
                run(connection, &range, &same_scores(b, 2));
                run(connection, &format!("DEL {first} {second}"), b":2\r\n");
            }
        }
    });
}

#[test]
fn a_store_removes_the_expiry() {
    on_connection(|connection| {
        run(connection, "ZADD zexpiry-a 1 a", b":1\r\n");
        run(connection, "EXPIRE zexpiry-a 5000", b":1\r\n");
        for command in COMMANDS {
            run(connection, "SET zexpiry-to value EX 5000", OK);
            let line = format!("{command} zexpiry-to 1 zexpiry-a");
            run(connection, &line, b":1\r\n");
            run(connection, "TTL zexpiry-to", b":-1\r\n");
            expect_seconds_left(connection, "zexpiry-a", 5000);
            run(connection, "EXPIRE zexpiry-to 5000", b":1\r\n");
            let line = format!("{command} zexpiry-to 1 zexpiry-none");
            run(connection, &line, b":0\r\n");
            run(connection, "TTL zexpiry-to", b":-2\r\n");
        }
        run(connection, "ZUNIONSTORE zexpiry-a 1 zexpiry-a", b":1\r\n");
        run(connection, "TTL zexpiry-a", b":-1\r\n");
    });
}

#[test]
fn a_refused_store_changes_nothing() {
    on_connection(|connection| {
        run(connection, "ZADD zrefused-a 1 a", b":1\r\n");
        run(connection, "SET zrefused-string value", OK);
        run(connection, "ZADD zrefused-to 5 x", b":1\r\n");
        run(connection, "EXPIRE zrefused-to 5000", b":1\r\n");
        for command in COMMANDS {
            for (ending, reply) in [
                (
                    "2 zrefused-a zrefused-string",
                    &b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n"[..],
                ),
                ("1 zrefused-a WRONG", b"-ERR syntax error\r\n"),
                ("3 zrefused-a", b"-ERR syntax error\r\n"),
            ] {
                let line = format!("{command} zrefused-to {ending}");
                run(connection, &line, reply);
            }
        }
        run(
            connection,
            "ZRANGE zrefused-to 0 -1 WITHSCORES",
            &words("x 5"),
        );
        expect_seconds_left(connection, "zrefused-to", 5000);
        run(connection, "GET zrefused-string", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn a_changed_source_leaves_the_stored_key() {
    check(&[
        ("ZADD zcopy-a 1 a 2 b", b":2\r\n"),
        ("ZUNIONSTORE zcopy-to 1 zcopy-a", b":2\r\n"),
        ("ZADD zcopy-a 9 a", b":0\r\n"),
        ("ZREM zcopy-a b", b":1\r\n"),
        ("ZRANGE zcopy-to 0 -1 WITHSCORES", &words("a 1 b 2")),
        ("ZREM zcopy-to a", b":1\r\n"),
        ("ZRANGE zcopy-a 0 -1 WITHSCORES", &words("a 9")),
        ("ZSCORE zcopy-to a", MISSING),
        ("DEL zcopy-a", b":1\r\n"),
        ("ZRANGE zcopy-to 0 -1", &words("b")),
        ("ZRANGE zcopy-a 0 -1", EMPTY),
    ]);
}

#[test]
fn a_store_is_seen_as_a_whole() {
    let range = request(&[b"ZRANGE", b"zwhole-to", b"0", b"-1", b"WITHSCORES"]);
    let states = [same_scores(300, 1), same_scores(300, 2)];
    let done = AtomicBool::new(false);
    on_connections(4, |connections| {
        let (writer, readers) = connections.split_first_mut().unwrap();
        fill(writer, "zwhole-1", 300, 1);
        fill(writer, "zwhole-2", 300, 2);
        run(writer, "ZUNIONSTORE zwhole-to 1 zwhole-1", b":300\r\n");
        scope(|scope| {
            for reader in readers {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        reader.send(&range);
                        let seen = reader.receive_exactly(states[0].len());
                        if !states.contains(&seen) {
                            done.store(true, Ordering::Relaxed);
                            panic!("a part of a store is seen");
                        }
                    }
                });
            }
            for round in 0..ROUNDS {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                let command = COMMANDS[round % 3];
                let source = round % 2 + 1;
                let line = format!("{command} zwhole-to 1 zwhole-{source}");
                run(writer, &line, b":300\r\n");
            }
            done.store(true, Ordering::Relaxed);
        });
    });
}

#[test]
fn stores_in_opposite_directions_finish() {
    on_connections(CLIENTS, |connections| {
        fill(&mut connections[0], "zcross-a", 100, 1);
        fill(&mut connections[0], "zcross-b", 100, 2);
        scope(|scope| {
            for (client, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        let (one, other) = if client % 2 == 0 {
                            ("zcross-a", "zcross-b")
                        } else {
                            ("zcross-b", "zcross-a")
                        };
                        let line = match (client / 2 + round) % 3 {
                            0 => format!("ZUNIONSTORE {one} 2 {one} {other} AGGREGATE MAX"),
                            1 => format!("ZINTERSTORE {one} 2 {other} {one} AGGREGATE MIN"),
                            _ => format!("ZDIFFSTORE {one} 2 {other} zcross-none"),
                        };
                        run(connection, &line, b":100\r\n");
                    }
                });
            }
        });
        for key in ["zcross-a", "zcross-b"] {
            let line = format!("ZCARD {key}");
            run(&mut connections[0], &line, b":100\r\n");
        }
    });
}

#[test]
fn many_clients_store_onto_their_own_source() {
    on_connections(CLIENTS, |connections| {
        run(&mut connections[0], "ZADD zsum 0 a", b":1\r\n");
        run(&mut connections[0], "ZADD zsum-one 1 a", b":1\r\n");
        scope(|scope| {
            for connection in connections.iter_mut() {
                scope.spawn(|| {
                    let store = request(&[b"ZUNIONSTORE", b"zsum", b"2", b"zsum", b"zsum-one"]);
                    exchange(connection, &store.repeat(ROUNDS), &b":1\r\n".repeat(ROUNDS));
                });
            }
        });
        run(&mut connections[0], "ZSCORE zsum a", b"$3\r\n800\r\n");
    });
}
