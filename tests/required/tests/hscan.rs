use std::collections::BTreeMap;
use support::{Connection, exchange, key, on_connection, on_connections, request, run};

type Fields = BTreeMap<Vec<u8>, Vec<u8>>;

const MOST_STEPS: usize = 100_000;

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn read_length(connection: &mut Connection, kind: u8) -> usize {
    let line = read_line(connection);
    assert!(line[0] == kind, "received \"{}\"", line.escape_ascii());
    let digits = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn read_bulk(connection: &mut Connection) -> Vec<u8> {
    let length = read_length(connection, b'$');
    let mut bulk = connection.receive_exactly(length + 2);
    bulk.truncate(length);
    bulk
}

fn step(connection: &mut Connection, arguments: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
    connection.send(&request(arguments));
    assert_eq!(read_length(connection, b'*'), 2);
    let cursor = read_bulk(connection);
    let count = read_length(connection, b'*');
    let found = (0..count).map(|_| read_bulk(connection)).collect();
    (cursor, found)
}

fn hscan(
    connection: &mut Connection,
    hash: &str,
    cursor: &[u8],
    options: &str,
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut arguments = vec![b"HSCAN", hash.as_bytes(), cursor];
    arguments.extend(options.split_whitespace().map(str::as_bytes));
    step(connection, &arguments)
}

fn walk_from(connection: &mut Connection, hash: &str, start: &[u8], options: &str) -> Vec<Vec<u8>> {
    let mut cursor = start.to_vec();
    let mut all = Vec::new();
    for _ in 0..MOST_STEPS {
        let (next, found) = hscan(connection, hash, &cursor, options);
        all.extend(found);
        if next == b"0" {
            return all;
        }
        cursor = next;
    }
    panic!("the walk does not end");
}

fn pairs(found: &[Vec<u8>]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (pairs, rest) = found.as_chunks::<2>();
    assert!(rest.is_empty(), "a field without a value");
    pairs.iter().cloned().map(|[a, b]| (a, b)).collect()
}

fn walk(connection: &mut Connection, hash: &str, options: &str) -> Fields {
    let found = walk_from(connection, hash, b"0", options);
    pairs(&found).into_iter().collect()
}

fn walk_names(connection: &mut Connection, hash: &str, options: &str) -> Vec<Vec<u8>> {
    let mut names = walk_from(connection, hash, b"0", options);
    names.sort();
    names.dedup();
    names
}

fn fields(name: &str, count: usize, size: usize) -> Fields {
    (0..count)
        .map(|number| (key(name, number), format!("{number:0>size$}").into_bytes()))
        .collect()
}

fn add(connection: &mut Connection, hash: &str, fields: &Fields) {
    let mut arguments = vec![b"HSET", hash.as_bytes()];
    for (field, value) in fields {
        arguments.extend([field.as_slice(), value]);
    }
    let reply = format!(":{}\r\n", fields.len());
    exchange(connection, &request(&arguments), reply.as_bytes());
}

fn remove(connection: &mut Connection, hash: &str, fields: &Fields) {
    let mut arguments = vec![b"HDEL", hash.as_bytes()];
    arguments.extend(fields.keys().map(Vec::as_slice));
    let reply = format!(":{}\r\n", fields.len());
    exchange(connection, &request(&arguments), reply.as_bytes());
}

fn check_changes(hash: &str, stay: usize, others: usize, count: usize) {
    let staying = fields("stay", stay, 5);
    let leaving = fields("leave", others, 5);
    let options = format!("COUNT {count}");
    on_connection(|connection| {
        add(connection, hash, &staying);
        let mut cursor = b"0".to_vec();
        let mut all = Fields::new();
        for number in 0..MOST_STEPS {
            if number < 80 && number % 10 == 0 {
                add(connection, hash, &leaving);
            }
            if number < 80 && number % 10 == 5 {
                remove(connection, hash, &leaving);
            }
            let (next, found) = hscan(connection, hash, &cursor, &options);
            all.extend(pairs(&found));
            if next == b"0" {
                all.retain(|field, _| field.starts_with(b"stay:"));
                assert!(all == staying);
                return;
            }
            cursor = next;
        }
        panic!("the walk does not end");
    });
}

#[test]
fn small_hash_gives_each_field_once() {
    on_connection(|connection| {
        let expected = fields("f", 10, 2);
        add(connection, "small", &expected);
        for options in ["", "COUNT 1", "COUNT 3", "COUNT 1000000", "MATCH f:*"] {
            let mut found = pairs(&walk_from(connection, "small", b"0", options));
            found.sort();
            assert!(found.into_iter().eq(expected.clone()), "{options}");
            let options = format!("{options} NOVALUES");
            let mut names = walk_from(connection, "small", b"0", &options);
            names.sort();
            assert!(names.iter().eq(expected.keys()), "{options}");
        }
    });
}

#[test]
fn large_hash_gives_every_field() {
    on_connection(|connection| {
        let expected = fields("f", 5000, 4);
        add(connection, "large", &expected);
        for options in ["", "COUNT 1", "COUNT 700", "COUNT 9223372036854775807"] {
            assert!(walk(connection, "large", options) == expected, "{options}");
        }
        let names = walk_names(connection, "large", "NOVALUES COUNT 100");
        assert!(names.iter().eq(expected.keys()));
    });
}

#[test]
fn long_values() {
    on_connection(|connection| {
        let expected = fields("f", 40, 20_000);
        add(connection, "long", &expected);
        assert!(walk(connection, "long", "") == expected);
        assert!(walk(connection, "long", "COUNT 1") == expected);
        let names = walk_names(connection, "long", "NOVALUES");
        assert!(names.iter().eq(expected.keys()));
    });
}

#[test]
fn binary_and_empty_fields_and_values() {
    on_connection(|connection| {
        let expected = Fields::from([
            (b"".to_vec(), b"empty".to_vec()),
            (b"empty".to_vec(), b"".to_vec()),
            (b"\x00\xff\r\n".to_vec(), b"\r\n\x00".to_vec()),
        ]);
        add(connection, "binary", &expected);
        assert_eq!(walk(connection, "binary", ""), expected);
        let (_, found) = step(
            connection,
            &[b"HSCAN", b"binary", b"0", b"MATCH", b"?\xff*"],
        );
        assert_eq!(found, [b"\x00\xff\r\n".as_slice(), b"\r\n\x00"]);
        let first = Fields::from([(b"\x00\xff\r\n".to_vec(), b"\r\n\x00".to_vec())]);
        let second = Fields::from([(b"".to_vec(), b"empty".to_vec())]);
        for (pattern, expected) in [(b"?\xff*".as_slice(), first), (b"", second)] {
            let mut cursor = b"0".to_vec();
            let mut all = Fields::new();
            for _ in 0..MOST_STEPS {
                let arguments: [&[u8]; 5] = [b"HSCAN", b"binary", &cursor, b"MATCH", pattern];
                let (next, found) = step(connection, &arguments);
                all.extend(pairs(&found));
                cursor = next;
                if cursor == b"0" {
                    break;
                }
            }
            assert_eq!(all, expected);
        }
    });
}

#[test]
fn fields_that_stay_are_found_while_others_come_and_go() {
    check_changes("changing", 1000, 4000, 10);
}

#[test]
fn few_fields_stay_while_many_come_and_go() {
    check_changes("changing-small", 10, 2000, 1);
}

#[test]
fn fields_that_stay_are_found_while_most_are_removed() {
    on_connection(|connection| {
        let staying = fields("stay", 50, 5);
        let leaving = fields("leave", 5000, 5);
        add(connection, "shrinking", &staying);
        add(connection, "shrinking", &leaving);
        let (cursor, mut all) = hscan(connection, "shrinking", b"0", "COUNT 1000");
        remove(connection, "shrinking", &leaving);
        if cursor != b"0" {
            all.extend(walk_from(connection, "shrinking", &cursor, ""));
        }
        let mut all: Fields = pairs(&all).into_iter().collect();
        all.retain(|field, _| field.starts_with(b"stay:"));
        assert!(all == staying);
        assert!(walk(connection, "shrinking", "") == staying);
    });
}

#[test]
fn patterns_match_fields_and_not_values() {
    on_connection(|connection| {
        run(
            connection,
            "HSET pattern a b b a ab x a*c y [d] z",
            b":5\r\n",
        );
        let filler = fields("filler", 2000, 4);
        for _ in 0..2 {
            for (pattern, expected) in [
                ("a", &["a"][..]),
                ("a*", &["a", "a*c", "ab"]),
                ("?", &["a", "b"]),
                ("[a-c]", &["a", "b"]),
                ("[^a]", &["b"]),
                ("a\\*c", &["a*c"]),
                ("\\[d\\]", &["[d]"]),
                ("x", &[]),
            ] {
                let found = walk(connection, "pattern", &format!("MATCH {pattern}"));
                let names = walk_names(connection, "pattern", &format!("NOVALUES MATCH {pattern}"));
                let expected = expected.iter().map(|name| name.as_bytes());
                assert!(found.keys().eq(expected.clone()), "{pattern}");
                assert!(names.iter().eq(expected), "{pattern}");
            }
            if walk(connection, "pattern", "").len() == 5 {
                add(connection, "pattern", &filler);
            }
        }
    });
}

#[test]
fn missing_key() {
    on_connection(|connection| {
        let empty = b"*2\r\n$1\r\n0\r\n*0\r\n";
        run(connection, "HSCAN missing 0", empty);
        run(connection, "HSCAN missing 77", empty);
        run(
            connection,
            "HSCAN missing 0 COUNT 5 MATCH a NOVALUES",
            empty,
        );
        run(connection, "HSET missing a 1", b":1\r\n");
        run(connection, "HDEL missing a", b":1\r\n");
        run(connection, "HSCAN missing 0", empty);
    });
}

#[test]
fn cursors_never_given_out() {
    on_connection(|connection| {
        for (hash, count) in [("cursor-small", 10), ("cursor-large", 2000)] {
            let expected = fields("f", count, 4);
            add(connection, hash, &expected);
            for cursor in ["1", "12345", "9223372036854775808", "18446744073709551615"] {
                let found = walk_from(connection, hash, cursor.as_bytes(), "COUNT 50");
                for (field, value) in pairs(&found) {
                    assert_eq!(expected.get(&field), Some(&value), "cursor {cursor}");
                }
            }
            assert!(walk(connection, hash, "") == expected);
        }
    });
}

#[test]
fn two_clients_walk_at_the_same_time() {
    on_connections(2, |connections| {
        let expected = fields("f", 1000, 4);
        add(&mut connections[0], "two", &expected);
        let mut cursors = [Some(b"0".to_vec()), Some(b"0".to_vec())];
        let mut all = [Fields::new(), Fields::new()];
        for _ in 0..MOST_STEPS {
            for client in 0..2 {
                if let Some(cursor) = &cursors[client] {
                    let options = ["COUNT 3", "COUNT 40"][client];
                    let (next, found) = hscan(&mut connections[client], "two", cursor, options);
                    all[client].extend(pairs(&found));
                    cursors[client] = Some(next).filter(|next| next != b"0");
                }
            }
            if cursors == [None, None] {
                break;
            }
        }
        assert!(cursors == [None, None], "the walks do not end");
        assert!(all[0] == expected);
        assert!(all[1] == expected);
    });
}

#[test]
fn options_in_any_order_repeated_and_in_small_letters() {
    on_connection(|connection| {
        run(connection, "HSET options a 1 b 2", b":2\r\n");
        for options in [
            "MATCH b COUNT 50 NOVALUES",
            "NOVALUES COUNT 50 MATCH b",
            "novalues count 50 match b",
            "NoValues NOVALUES MATCH a COUNT 1 mAtCh b COUNT 50",
        ] {
            let names = walk_names(connection, "options", options);
            assert_eq!(names, [b"b"], "{options}");
        }
    });
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        connection.send(&request(&[b"HELLO", b"3"]));
        connection.send(&request(&[b"PING", b"after-hello"]));
        let mut reply = Vec::new();
        while !reply.ends_with(b"$11\r\nafter-hello\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        assert!(reply.starts_with(b"%"), "\"{}\"", reply.escape_ascii());
        for (hash, count) in [("resp3-small", 10), ("resp3-large", 1000)] {
            let expected = fields("f", count, 4);
            add(connection, hash, &expected);
            assert!(walk(connection, hash, "") == expected);
            let names = walk_names(connection, hash, "NOVALUES");
            assert!(names.iter().eq(expected.keys()));
        }
        run(
            connection,
            "HSCAN resp3-missing 0",
            b"*2\r\n$1\r\n0\r\n*0\r\n",
        );
    });
}
