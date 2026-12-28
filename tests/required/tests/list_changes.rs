use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_list, expect_seconds_left,
    on_connection, on_connections, request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const NULL: &[u8] = b"_\r\n";
const OUT_OF_RANGE: &[u8] = b"-ERR index out of range\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const NEARLY_SMALLEST: &str = "-9223372036854775807";
const CLIENTS: usize = 8;
const ROUNDS: usize = 200;
const VALUES: usize = 40;
const PATIENCE: Duration = Duration::from_secs(10);

fn numbered(count: usize, size: usize) -> Vec<String> {
    (0..count)
        .map(|number| format!("{number:0size$}"))
        .collect()
}

fn lists(name: &str) -> Vec<(String, Vec<String>)> {
    [(5, 3), (128, 3), (129, 3), (5, 200), (300, 3)]
        .map(|(count, size)| (format!("{name}-{count}-{size}"), numbered(count, size)))
        .into()
}

fn repeated_lists(name: &str) -> Vec<(String, Vec<String>)> {
    [(1, 0), (25, 0), (1, 200), (60, 0)]
        .map(|(times, size)| {
            let values =
                ["a", "b", "a", "c", "a"].map(|value| value.to_string() + &"-".repeat(size));
            (
                format!("{name}-{times}-{size}"),
                vec![values; times].concat(),
            )
        })
        .into()
}

fn push(connection: &mut Connection, key: &str, values: &[String]) {
    let mut words: Vec<&[u8]> = vec![b"RPUSH", key.as_bytes()];
    words.extend(values.iter().map(String::as_bytes));
    exchange(connection, &request(&words), &integer(values.len()));
}

fn integer(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn integers(numbers: &[usize]) -> Vec<u8> {
    let start = format!("*{}\r\n", numbers.len()).into_bytes();
    let numbers = numbers.iter().flat_map(|number| integer(*number));
    start.into_iter().chain(numbers).collect()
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

fn move_value(source: &mut Vec<String>, target: &mut Vec<String>, from: &str, to: &str) -> String {
    let position = if from == "LEFT" { 0 } else { source.len() - 1 };
    let value = source.remove(position);
    let position = if to == "LEFT" { 0 } else { target.len() };
    target.insert(position, value.clone());
    value
}

fn directions() -> [(&'static str, &'static str); 4] {
    [
        ("LEFT", "LEFT"),
        ("LEFT", "RIGHT"),
        ("RIGHT", "LEFT"),
        ("RIGHT", "RIGHT"),
    ]
}

fn move_line(source: &str, target: &str, from: &str, to: &str) -> String {
    format!("LMOVE {source} {target} {from} {to}")
}

#[test]
fn lset() {
    on_connection(|connection| {
        for (key, mut values) in lists("set") {
            push(connection, &key, &values);
            let length = values.len();
            for (number, position) in [0, length - 1, length / 2, 1].into_iter().enumerate() {
                for from_end in [false, true] {
                    let value = format!("new-{number}-{from_end}");
                    let index = if from_end {
                        format!("-{}", length - position)
                    } else {
                        position.to_string()
                    };
                    run(connection, &format!("LSET {key} {index} {value}"), OK);
                    values[position] = value;
                    expect_list(connection, key.as_bytes(), &values);
                }
            }
            for index in [
                &length.to_string(),
                &format!("-{}", length + 1),
                LARGEST,
                SMALLEST,
            ] {
                run(connection, &format!("LSET {key} {index} x"), OUT_OF_RANGE);
            }
            expect_list(connection, key.as_bytes(), &values);
        }
        run(connection, "LSET set-missing 0 a", NO_KEY);
        run(connection, "EXISTS set-missing", b":0\r\n");
    });
}

#[test]
fn lset_makes_a_small_list_large() {
    on_connection(|connection| {
        for size in [0, 1, 127, 128, 129, 1536, 70_000] {
            let key = format!("set-size-{size}");
            let mut values = numbered(5, 3);
            push(connection, &key, &values);
            values[2] = "v".repeat(size);
            let words = [b"LSET", key.as_bytes(), b"2", values[2].as_bytes()];
            exchange(connection, &request(&words), OK);
            expect_list(connection, key.as_bytes(), &values);
            run(connection, &format!("LSET {key} 2 short"), OK);
            values[2] = "short".into();
            expect_list(connection, key.as_bytes(), &values);
        }
        let mut values = numbered(100, 3);
        push(connection, "set-bytes", &values);
        for position in 0..values.len() {
            values[position] = format!("{position:030}");
            let line = format!("LSET set-bytes {position} {}", values[position]);
            run(connection, &line, OK);
            expect_list(connection, b"set-bytes", &values);
        }
    });
}

#[test]
fn lrem() {
    on_connection(|connection| {
        for count in [
            "0",
            "1",
            "2",
            "-1",
            "-2",
            "1000",
            "-1000",
            LARGEST,
            NEARLY_SMALLEST,
        ] {
            for (key, mut values) in repeated_lists(&format!("rem{count}")) {
                push(connection, &key, &values);
                let number: i64 = count.parse().unwrap();
                let gone = values[0].clone();
                let mut left = match number.unsigned_abs() as usize {
                    0 => usize::MAX,
                    most => most,
                };
                let before = values.len();
                let mut keep = |value: &String| {
                    let remove = *value == gone && left > 0;
                    left -= usize::from(remove);
                    !remove
                };
                if number < 0 {
                    values.reverse();
                    values.retain(&mut keep);
                    values.reverse();
                } else {
                    values.retain(&mut keep);
                }
                let line = format!("LREM {key} {count} {gone}");
                run(connection, &line, &integer(before - values.len()));
                expect_list(connection, key.as_bytes(), &values);
                run(connection, &format!("LREM {key} {count} none"), b":0\r\n");
                expect_list(connection, key.as_bytes(), &values);
            }
        }
        run(connection, "LREM rem-missing 0 a", b":0\r\n");
    });
}

#[test]
fn lrem_removes_an_empty_list() {
    on_connection(|connection| {
        for (count, length) in [("0", 3), ("3", 3), ("-3", 3), ("0", 300), ("-300", 300)] {
            let key = format!("rem-all{count}-{length}");
            push(connection, &key, &vec!["a".to_string(); length]);
            run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
            run(
                connection,
                &format!("LREM {key} {count} a"),
                &integer(length),
            );
            run(connection, &format!("EXISTS {key}"), b":0\r\n");
            run(connection, &format!("RPUSH {key} a"), b":1\r\n");
            run(connection, &format!("TTL {key}"), b":-1\r\n");
        }
    });
}

#[test]
fn linsert() {
    on_connection(|connection| {
        for (key, mut values) in repeated_lists("insert") {
            push(connection, &key, &values);
            let letters = [0, 1, 3].map(|position| values[position].clone());
            for (number, next_to) in letters.iter().enumerate() {
                for (side, distance) in [("BEFORE", 0), ("AFTER", 1), ("before", 0)] {
                    let value = format!("new-{number}-{side}");
                    let first = values.iter().position(|value| value == next_to).unwrap();
                    values.insert(first + distance, value.clone());
                    let line = format!("LINSERT {key} {side} {next_to} {value}");
                    run(connection, &line, &integer(values.len()));
                    expect_list(connection, key.as_bytes(), &values);
                }
            }
            run(
                connection,
                &format!("LINSERT {key} BEFORE none x"),
                b":-1\r\n",
            );
            run(
                connection,
                &format!("LINSERT {key} AFTER none x"),
                b":-1\r\n",
            );
            expect_list(connection, key.as_bytes(), &values);
        }
        run(connection, "LINSERT insert-missing BEFORE a x", b":0\r\n");
        run(connection, "LINSERT insert-missing AFTER a x", b":0\r\n");
        run(connection, "EXISTS insert-missing", b":0\r\n");
    });
}

#[test]
fn linsert_makes_a_small_list_large() {
    on_connection(|connection| {
        let mut values = numbered(120, 3);
        push(connection, "insert-count", &values);
        for number in 0..20 {
            let value = format!("new-{number}");
            let line = format!("LINSERT insert-count AFTER 119 {value}");
            values.insert(120, value);
            run(connection, &line, &integer(values.len()));
            expect_list(connection, b"insert-count", &values);
        }
        for size in [128, 129, 1536, 70_000] {
            let key = format!("insert-size-{size}");
            let mut values = numbered(5, 3);
            push(connection, &key, &values);
            values.insert(2, "v".repeat(size));
            let line = format!("LINSERT {key} BEFORE 002 {}", values[2]);
            run(connection, &line, b":6\r\n");
            expect_list(connection, key.as_bytes(), &values);
        }
    });
}

#[test]
fn lpos() {
    let found: [(&str, &[u8]); 26] = [
        ("a", b":0\r\n"),
        ("c", b":2\r\n"),
        ("none", MISSING),
        ("a RANK 1", b":0\r\n"),
        ("a RANK 2", b":3\r\n"),
        ("a RANK 4", MISSING),
        ("a RANK -1", b":6\r\n"),
        ("a RANK -3", b":0\r\n"),
        ("a RANK -4", MISSING),
        (&format!("a RANK {LARGEST}"), MISSING),
        (&format!("a RANK {NEARLY_SMALLEST}"), MISSING),
        ("a COUNT 0", &integers(&[0, 3, 6])),
        ("a COUNT 1", &integers(&[0])),
        ("a COUNT 2", &integers(&[0, 3])),
        (&format!("a COUNT {LARGEST}"), &integers(&[0, 3, 6])),
        ("none COUNT 0", EMPTY),
        ("none COUNT 2", EMPTY),
        ("b MAXLEN 0", b":1\r\n"),
        ("b MAXLEN 1", MISSING),
        ("b MAXLEN 2", b":1\r\n"),
        (&format!("b MAXLEN {LARGEST}"), b":1\r\n"),
        ("a RANK 2 RANK 3", b":6\r\n"),
        ("a COUNT 1 COUNT 2", &integers(&[0, 3])),
        ("a rank 2 count 1", &integers(&[3])),
        ("7 COUNT 0", EMPTY),
        ("A", MISSING),
    ];
    on_connection(|connection| {
        run(connection, "RPUSH pos a b c a b c a", b":7\r\n");
        for (arguments, reply) in found {
            run(connection, &format!("LPOS pos {arguments}"), reply);
        }
        run(connection, "LPOS pos-missing a", MISSING);
        run(connection, "LPOS pos-missing a COUNT 0", EMPTY);
        run(
            connection,
            "LPOS pos-missing a RANK -1 COUNT 2 MAXLEN 3",
            EMPTY,
        );
        run(connection, "RPUSH pos-numbers 5 05 -1 5", b":4\r\n");
        run(connection, "LPOS pos-numbers 5 COUNT 0", &integers(&[0, 3]));
        run(connection, "LPOS pos-numbers 05", b":1\r\n");
        run(connection, "LPOS pos-numbers -1", b":2\r\n");
    });
}

#[test]
fn lpos_with_all_options() {
    on_connection(|connection| {
        for (key, values) in repeated_lists("pos-all") {
            push(connection, &key, &values);
            let length = values.len();
            for rank in [1_isize, 2, 3, 40, -1, -2, -3, -40] {
                for count in [0, 1, 2, 50] {
                    for most in [0, 1, 3, 4, 130, length, length + 1] {
                        let mut positions: Vec<_> = (0..length).collect();
                        if rank < 0 {
                            positions.reverse();
                        }
                        positions.truncate(if most == 0 { length } else { most });
                        positions.retain(|position| values[*position] == values[0]);
                        let skipped = positions.len().min(rank.unsigned_abs() - 1);
                        positions.drain(..skipped);
                        let first = positions.first().map_or(MISSING.to_vec(), |p| integer(*p));
                        positions.truncate(if count == 0 { length } else { count });
                        let value = &values[0];
                        let line = format!("LPOS {key} {value} MAXLEN {most} RANK {rank}");
                        run(connection, &line, &first);
                        let line = format!("{line} COUNT {count}");
                        run(connection, &line, &integers(&positions));
                    }
                }
            }
        }
    });
}

#[test]
fn lpushx_and_rpushx() {
    check(&[
        ("LPUSHX pushx-missing a", b":0\r\n"),
        ("RPUSHX pushx-missing a b", b":0\r\n"),
        ("EXISTS pushx-missing", b":0\r\n"),
        ("RPUSH pushx c", b":1\r\n"),
        ("LPUSHX pushx b a", b":3\r\n"),
        ("RPUSHX pushx d e", b":5\r\n"),
        ("lpushx pushx z", b":6\r\n"),
        ("rpushx pushx f", b":7\r\n"),
        (
            "LRANGE pushx 0 -1",
            &array(&["z", "a", "b", "c", "d", "e", "f"]),
        ),
        ("LTRIM pushx 1 0", OK),
        ("RPUSHX pushx a", b":0\r\n"),
        ("EXISTS pushx", b":0\r\n"),
    ]);
}

#[test]
fn lpushx_and_rpushx_make_a_small_list_large() {
    on_connection(|connection| {
        for (key, mut values) in lists("pushx-large") {
            push(connection, &key, &values);
            for size in [2, 128, 129, 1536] {
                let value = "v".repeat(size);
                values.insert(0, value.clone());
                let line = format!("LPUSHX {key} {value}");
                run(connection, &line, &integer(values.len()));
                values.push(value.clone());
                let line = format!("RPUSHX {key} {value}");
                run(connection, &line, &integer(values.len()));
                expect_list(connection, key.as_bytes(), &values);
            }
        }
    });
}

#[test]
fn moves_between_two_lists() {
    on_connection(|connection| {
        for (number, (from, to)) in directions().into_iter().enumerate() {
            for (source, first) in lists(&format!("move-from-{number}")) {
                for (target, second) in lists(&format!("move-to-{number}")) {
                    let (mut first, mut second) = (first.clone(), second);
                    push(connection, &source, &first);
                    push(connection, &target, &second);
                    for _ in 0..3 {
                        let value = move_value(&mut first, &mut second, from, to);
                        let line = move_line(&source, &target, from, to);
                        run(connection, &line, &bulk(value.as_bytes()));
                    }
                    expect_list(connection, source.as_bytes(), &first);
                    expect_list(connection, target.as_bytes(), &second);
                    run(connection, &format!("DEL {source} {target}"), b":2\r\n");
                }
            }
        }
    });
}

#[test]
fn moves_within_one_list() {
    on_connection(|connection| {
        for (number, (from, to)) in directions().into_iter().enumerate() {
            for (key, mut values) in lists(&format!("move-within-{number}")) {
                push(connection, &key, &values);
                for _ in 0..3 {
                    let mut moved = Vec::new();
                    let value = move_value(&mut values, &mut moved, from, to);
                    let end = if to == "LEFT" { 0 } else { values.len() };
                    values.insert(end, value.clone());
                    let line = move_line(&key, &key, from, to);
                    run(connection, &line, &bulk(value.as_bytes()));
                    expect_list(connection, key.as_bytes(), &values);
                }
            }
        }
    });
}

#[test]
fn moves_to_a_missing_list_until_the_source_is_empty() {
    on_connection(|connection| {
        for (number, (from, to)) in directions().into_iter().enumerate() {
            for (source, mut first) in lists(&format!("move-all-{number}")) {
                let target = format!("{source}-target");
                let mut second = Vec::new();
                push(connection, &source, &first);
                while !first.is_empty() {
                    let value = move_value(&mut first, &mut second, from, to);
                    let line = move_line(&source, &target, from, to);
                    run(connection, &line, &bulk(value.as_bytes()));
                }
                run(connection, &format!("EXISTS {source}"), b":0\r\n");
                expect_list(connection, target.as_bytes(), &second);
                let line = move_line(&source, &target, from, to);
                run(connection, &line, MISSING);
                expect_list(connection, target.as_bytes(), &second);
            }
        }
    });
}

#[test]
fn moves_make_a_small_list_large() {
    on_connection(|connection| {
        for size in [127, 128, 129, 1536, 70_000] {
            let (source, target) = (format!("move-long-{size}"), format!("move-short-{size}"));
            let value = "v".repeat(size);
            push(connection, &source, std::slice::from_ref(&value));
            push(connection, &target, &numbered(5, 3));
            let line = format!("RPOPLPUSH {source} {target}");
            run(connection, &line, &bulk(value.as_bytes()));
            let mut values = numbered(5, 3);
            values.insert(0, value);
            expect_list(connection, target.as_bytes(), &values);
        }
    });
}

#[test]
fn moves_from_a_missing_list() {
    check(&[
        ("LMOVE from-missing to-missing LEFT RIGHT", MISSING),
        ("RPOPLPUSH from-missing to-missing", MISSING),
        ("LMOVE from-missing from-missing LEFT RIGHT", MISSING),
        ("RPOPLPUSH from-missing from-missing", MISSING),
        ("EXISTS from-missing to-missing", b":0\r\n"),
        ("RPUSH to-present a", b":1\r\n"),
        ("LMOVE from-missing to-present LEFT RIGHT", MISSING),
        ("RPOPLPUSH from-missing to-present", MISSING),
        ("lmove to-present to-present left Right", b"$1\r\na\r\n"),
        ("rpoplpush to-present to-present", b"$1\r\na\r\n"),
        ("LRANGE to-present 0 -1", &array(&["a"])),
    ]);
}

#[test]
fn the_expiry_after_changes() {
    on_connection(|connection| {
        run(connection, "RPUSH ttl a b c", b":3\r\n");
        run(connection, "EXPIRE ttl 5000", b":1\r\n");
        for (line, reply) in [
            ("LSET ttl 0 d", OK),
            ("LINSERT ttl BEFORE b e", b":4\r\n"),
            ("LREM ttl 0 b", b":1\r\n"),
            ("LPUSHX ttl f", b":4\r\n"),
            ("RPUSHX ttl g", b":5\r\n"),
            ("LMOVE ttl ttl LEFT RIGHT", b"$1\r\nf\r\n"),
            ("RPOPLPUSH ttl ttl", b"$1\r\nf\r\n"),
        ] {
            run(connection, line, reply);
            expect_seconds_left(connection, "ttl", 5000);
        }
        expect_list(connection, b"ttl", &["f", "d", "e", "c", "g"]);
    });
}

#[test]
fn the_expiry_of_both_lists_after_a_move() {
    on_connection(|connection| {
        for (name, line) in [
            ("lmove", "LMOVE SOURCE TARGET LEFT LEFT"),
            ("rpoplpush", "RPOPLPUSH SOURCE TARGET"),
        ] {
            let [source, target, new] =
                ["source", "target", "new"].map(|end| format!("ttl-{name}-{end}"));
            let line = line.replace("SOURCE", &source);
            let to_target = line.replace("TARGET", &target);
            let to_new = line.replace("TARGET", &new);
            let within = line.replace("TARGET", &source);
            let value = bulk(b"a");
            run(connection, &format!("RPUSH {source} a a a"), b":3\r\n");
            run(connection, &format!("RPUSH {target} b"), b":1\r\n");
            run(connection, &format!("EXPIRE {source} 5000"), b":1\r\n");
            run(connection, &format!("EXPIRE {target} 9000"), b":1\r\n");
            run(connection, &to_target, &value);
            expect_seconds_left(connection, &source, 5000);
            expect_seconds_left(connection, &target, 9000);
            run(connection, &to_new, &value);
            expect_seconds_left(connection, &source, 5000);
            run(connection, &format!("TTL {new}"), b":-1\r\n");
            run(connection, &within, &value);
            expect_seconds_left(connection, &source, 5000);
            run(connection, &to_new, &value);
            run(connection, &format!("TTL {source}"), b":-2\r\n");
            run(connection, &format!("RPUSH {source} a"), b":1\r\n");
            run(connection, &format!("TTL {source}"), b":-1\r\n");
        }
    });
}

#[test]
fn an_expired_list_is_missing() {
    on_connection(|connection| {
        for name in ["read", "target", "last"] {
            run(connection, &format!("RPUSH expired-{name} a b"), b":2\r\n");
        }
        for name in ["read", "target", "last"] {
            run(connection, &format!("EXPIRE expired-{name} 1"), b":1\r\n");
        }
        wait_until_gone(connection, "expired-last");
        for (line, reply) in [
            ("LSET expired-read 0 a", NO_KEY),
            ("LREM expired-read 0 a", b":0\r\n"),
            ("LINSERT expired-read BEFORE a b", b":0\r\n"),
            ("LPOS expired-read a", MISSING),
            ("LPUSHX expired-read a", b":0\r\n"),
            ("RPUSHX expired-read a", b":0\r\n"),
            ("RPOPLPUSH expired-read expired-target", MISSING),
            ("EXISTS expired-read expired-target", b":0\r\n"),
            ("RPUSH expired-source c", b":1\r\n"),
            (
                "LMOVE expired-source expired-target LEFT LEFT",
                b"$1\r\nc\r\n",
            ),
            ("TTL expired-target", b":-1\r\n"),
        ] {
            run(connection, line, reply);
        }
        expect_list(connection, b"expired-target", &["c"]);
    });
}

#[test]
fn binary_and_empty_values() {
    let every: Vec<u8> = (0..=255).collect();
    let (source, target): (&[u8], &[u8]) = (b"\r\n\0", b"");
    on_connection(|connection| {
        let steps: [(&[&[u8]], &[u8]); 9] = [
            (&[b"RPUSH", source, b"", &every, b"\r\n"], b":3\r\n"),
            (&[b"LPOS", source, &every], b":1\r\n"),
            (&[b"LPOS", source, b""], b":0\r\n"),
            (&[b"LINSERT", source, b"AFTER", &every, b""], b":4\r\n"),
            (&[b"LREM", source, b"-1", b""], b":1\r\n"),
            (&[b"LSET", source, b"0", b"\0"], OK),
            (&[b"RPUSHX", source, b""], b":4\r\n"),
            (&[b"RPOPLPUSH", source, target], b"$0\r\n\r\n"),
            (&[b"RPOPLPUSH", source, target], b"$2\r\n\r\n\r\n"),
        ];
        for (words, reply) in steps {
            exchange(connection, &request(words), reply);
        }
        expect_list(connection, source, &[b"\0", &every[..]]);
        expect_list(connection, target, &[&b"\r\n"[..], b""]);
    });
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("RPUSH hello a b", &b":2\r\n"[..]),
            ("LPOS hello b", b":1\r\n"),
            ("LPOS hello none", NULL),
            ("LPOS hello-missing a", NULL),
            ("LPOS hello none COUNT 0", EMPTY),
            ("LPOS hello-missing a COUNT 0", EMPTY),
            ("LPOS hello a COUNT 0", b"*1\r\n:0\r\n"),
            ("LMOVE hello-missing hello LEFT LEFT", NULL),
            ("RPOPLPUSH hello-missing hello", NULL),
            ("LMOVE hello hello LEFT RIGHT", b"$1\r\na\r\n"),
            ("LSET hello 0 c", OK),
            ("LRANGE hello 0 -1", &array(&["c", "a"])),
        ] {
            run(connection, line, reply);
        }
    });
}

fn move_many(connection: &mut Connection, client: usize) {
    let (source, target) = if client.is_multiple_of(2) {
        ("clients-a", "clients-b")
    } else {
        ("clients-b", "clients-a")
    };
    let line = match client / 2 {
        0 => format!("RPOPLPUSH {source} {target}"),
        1 => move_line(source, target, "LEFT", "RIGHT"),
        2 => move_line(source, target, "LEFT", "LEFT"),
        _ => move_line(source, target, "RIGHT", "RIGHT"),
    };
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let request = request(&words);
    let length = bulk(b"000").len();
    for _ in 0..ROUNDS {
        connection.send(&request);
        let start = connection.receive_exactly(MISSING.len());
        if start != MISSING {
            let rest = connection.receive_exactly(length - start.len());
            assert!(start.starts_with(b"$3\r\n") && rest.ends_with(b"\r\n"));
        }
    }
}

#[test]
fn many_clients_move_in_opposite_directions() {
    let expected = numbered(VALUES, 3);
    on_connection(|connection| push(connection, "clients-a", &expected));
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            for (client, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || move_many(connection, client));
            }
        });
    });
    on_connection(|connection| {
        let mut left = Vec::new();
        for source in [b"clients-a", b"clients-b"] {
            loop {
                connection.send(&request(&[b"RPOPLPUSH", source, b"clients-all"]));
                let start = connection.receive_exactly(MISSING.len());
                if start == MISSING {
                    break;
                }
                let rest = connection.receive_exactly(bulk(b"000").len() - start.len());
                left.push([start, rest].concat());
            }
        }
        left.sort();
        let expected: Vec<_> = expected
            .iter()
            .map(|value| bulk(value.as_bytes()))
            .collect();
        assert!(left == expected, "values are lost or doubled");
        run(connection, "LLEN clients-all", &integer(VALUES));
    });
}
