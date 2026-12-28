use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, OK, exchange, key, on_connection, on_connections, request, run, set, set_many,
};

const MOST_STEPS: usize = 200_000;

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

fn scan(connection: &mut Connection, cursor: &[u8], options: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
    step(connection, &[&[b"SCAN", cursor], options].concat())
}

fn walk_from(connection: &mut Connection, start: &[u8], options: &[&[u8]]) -> BTreeSet<Vec<u8>> {
    let mut cursor = start.to_vec();
    let mut all = BTreeSet::new();
    for _ in 0..MOST_STEPS {
        let (next, found) = scan(connection, &cursor, options);
        all.extend(found);
        if next == b"0" {
            return all;
        }
        cursor = next;
    }
    panic!("the walk does not end");
}

fn walk(connection: &mut Connection, options: &[&[u8]]) -> BTreeSet<Vec<u8>> {
    walk_from(connection, b"0", options)
}

fn keys(name: &str, count: usize) -> BTreeSet<Vec<u8>> {
    (0..count).map(|number| key(name, number)).collect()
}

fn delete_many(connection: &mut Connection, name: &str, count: usize) {
    let names: Vec<_> = (0..count).map(|number| key(name, number)).collect();
    let mut arguments = vec![b"DEL".as_slice()];
    arguments.extend(names.iter().map(Vec::as_slice));
    let reply = format!(":{count}\r\n");
    exchange(connection, &request(&arguments), reply.as_bytes());
}

fn check_pattern(prefix: &str, names: &[&[u8]], cases: &[(&[u8], &[&[u8]])]) {
    let prefix = prefix.as_bytes();
    on_connection(|connection| {
        for name in names {
            set(connection, &[prefix, name].concat(), b"value");
        }
        for (pattern, expected) in cases {
            let expected: BTreeSet<_> = expected
                .iter()
                .map(|name| [prefix, name].concat())
                .collect();
            let whole = [prefix, pattern].concat();
            let found = walk(connection, &[b"MATCH", &whole, b"COUNT", b"1000"]);
            assert!(
                found == expected,
                "\"{}\" finds {}",
                whole.escape_ascii(),
                shown(&found)
            );
        }
    });
}

fn shown(names: &BTreeSet<Vec<u8>>) -> String {
    let names: Vec<_> = names
        .iter()
        .map(|name| name.escape_ascii().to_string())
        .collect();
    names.join(" ")
}

#[test]
fn finds_every_key() {
    on_connection(|connection| {
        set_many(connection, "every", 0..5000, 10);
        let mut found = walk(connection, &[]);
        found.retain(|name| name.starts_with(b"every:"));
        assert!(found == keys("every", 5000));
    });
}

#[test]
fn every_count_finds_every_key() {
    on_connection(|connection| {
        set_many(connection, "count", 0..1000, 10);
        for count in ["1", "7", "1000", "1000000", "9223372036854775807"] {
            let options: [&[u8]; 4] = [b"COUNT", count.as_bytes(), b"MATCH", b"count:*"];
            let found = walk(connection, &options);
            assert!(found == keys("count", 1000), "COUNT {count}");
        }
    });
}

#[test]
fn keys_that_stay_are_found_while_others_come_and_go() {
    on_connection(|connection| {
        set_many(connection, "stay", 0..2000, 10);
        let mut cursor = b"0".to_vec();
        let mut all = BTreeSet::new();
        for number in 0..MOST_STEPS {
            if number < 160 && number % 20 == 5 {
                set_many(connection, "leave", 0..6000, 10);
            }
            if number < 160 && number % 20 == 15 {
                delete_many(connection, "leave", 6000);
            }
            let (next, found) = scan(connection, &cursor, &[b"COUNT", b"20"]);
            all.extend(found);
            if next == b"0" {
                all.retain(|name| name.starts_with(b"stay:"));
                assert!(all == keys("stay", 2000));
                return;
            }
            cursor = next;
        }
        panic!("the walk does not end");
    });
}

#[test]
fn keys_that_stay_are_found_while_most_are_deleted() {
    on_connection(|connection| {
        set_many(connection, "few", 0..100, 10);
        set_many(connection, "most", 0..10000, 10);
        let (cursor, mut all) = scan(connection, b"0", &[b"COUNT", b"2000"]);
        delete_many(connection, "most", 10000);
        if cursor != b"0" {
            all.extend(walk_from(connection, &cursor, &[]));
        }
        let mut all: BTreeSet<_> = all.into_iter().collect();
        all.retain(|name| name.starts_with(b"few:"));
        assert!(all == keys("few", 100));
        assert!(walk(connection, &[b"MATCH", b"most:*"]).is_empty());
    });
}

#[test]
fn match_with_stars_and_question_marks() {
    check_pattern(
        "star:",
        &[b"", b"a", b"ab", b"abc", b"aXbXc", b"b", b"ABC"],
        &[
            (b"*", &[b"", b"a", b"ab", b"abc", b"aXbXc", b"b", b"ABC"]),
            (b"***", &[b"", b"a", b"ab", b"abc", b"aXbXc", b"b", b"ABC"]),
            (b"a*", &[b"a", b"ab", b"abc", b"aXbXc"]),
            (b"*c", &[b"abc", b"aXbXc"]),
            (b"*b*", &[b"ab", b"abc", b"aXbXc", b"b"]),
            (b"a*b*c", &[b"abc", b"aXbXc"]),
            (b"a*bc", &[b"abc"]),
            (b"?", &[b"a", b"b"]),
            (b"??", &[b"ab"]),
            (b"a?c", &[b"abc"]),
            (b"?*", &[b"a", b"ab", b"abc", b"aXbXc", b"b", b"ABC"]),
            (b"*??c", &[b"abc", b"aXbXc"]),
        ],
    );
}

#[test]
fn match_with_sets() {
    check_pattern(
        "set:",
        &[b"a", b"b", b"c", b"d", b"A", b"-", b"^", b"!", b"ab", b"]"],
        &[
            (b"[a-c]", &[b"a", b"b", b"c"]),
            (b"[c-a]", &[b"a", b"b", b"c"]),
            (b"[ad]", &[b"a", b"d"]),
            (b"[^a]", &[b"b", b"c", b"d", b"A", b"-", b"^", b"!", b"]"]),
            (b"[^a-c]", &[b"d", b"A", b"-", b"^", b"!", b"]"]),
            (b"[!a]", &[b"!", b"a"]),
            (b"[a^]", &[b"a", b"^"]),
            (b"[-a]", &[b"-", b"a"]),
            (b"[a\\-c]", &[b"a", b"-", b"c"]),
            (b"[\\]]", &[b"]"]),
            (b"[ab][b]", &[b"ab"]),
            (b"[]", &[]),
            (b"[a", &[b"a"]),
        ],
    );
}

#[test]
fn match_with_escapes() {
    check_pattern(
        "escape:",
        &[b"a", b"*", b"?", b"[a]", b"\\", b"xyz"],
        &[
            (b"\\*", &[b"*"]),
            (b"\\?", &[b"?"]),
            (b"\\[a\\]", &[b"[a]"]),
            (b"\\[a]", &[b"[a]"]),
            (b"\\\\", &[b"\\"]),
            (b"\\a", &[b"a"]),
            (b"[*]", &[b"*"]),
            (b"[?*]", &[b"?", b"*"]),
            (b"\\x*", &[b"xyz"]),
        ],
    );
}

#[test]
fn match_without_wildcards() {
    check_pattern(
        "plain",
        &[b"", b":a", b":a:b", b":A"],
        &[
            (b"", &[b""]),
            (b":a", &[b":a"]),
            (b":A", &[b":A"]),
            (b":missing", &[]),
        ],
    );
}

#[test]
fn match_with_binary_bytes() {
    check_pattern(
        "binary:",
        &[b"\xff\x00\r\n", b"\xfe\x00", b"\x00", b"\xc3\xa9", b"\x80"],
        &[
            (b"\xff*", &[b"\xff\x00\r\n"]),
            (b"*\x00", &[b"\xfe\x00", b"\x00"]),
            (b"?\x00*", &[b"\xff\x00\r\n", b"\xfe\x00"]),
            (b"[\xfe-\xff]\x00*", &[b"\xff\x00\r\n", b"\xfe\x00"]),
            (b"[^\x00-\x7f]", &[b"\x80"]),
            (b"??", &[b"\xfe\x00", b"\xc3\xa9"]),
            (b"*\r\n", &[b"\xff\x00\r\n"]),
        ],
    );
}

#[test]
fn an_empty_pattern_finds_the_empty_key_only() {
    on_connection(|connection| {
        set(connection, b"", b"value");
        set(connection, b"empty-pattern", b"value");
        let expected = BTreeSet::from([Vec::new()]);
        assert_eq!(walk(connection, &[b"MATCH", b""]), expected);
    });
}

#[test]
fn types() {
    on_connection(|connection| {
        run(connection, "SET type:string value", OK);
        run(connection, "SET type:number 12", OK);
        run(connection, "RPUSH type:list a", b":1\r\n");
        run(connection, "SADD type:set a", b":1\r\n");
        run(connection, "ZADD type:zset 1 a", b":1\r\n");
        run(connection, "HSET type:hash a 1", b":1\r\n");
        for (kind, expected) in [
            ("string", &["type:string", "type:number"][..]),
            ("list", &["type:list"]),
            ("set", &["type:set"]),
            ("zset", &["type:zset"]),
            ("hash", &["type:hash"]),
        ] {
            let expected: BTreeSet<_> =
                expected.iter().map(|name| name.as_bytes().into()).collect();
            for kind in [kind.to_string(), kind.to_uppercase()] {
                let options: [&[u8]; 4] = [b"MATCH", b"type:*", b"TYPE", kind.as_bytes()];
                assert_eq!(walk(connection, &options), expected, "TYPE {kind}");
            }
        }
        let error = b"-ERR unknown type name 'NoPe'\r\n";
        run(connection, "SCAN 0 TYPE NoPe", error);
    });
}

#[test]
fn a_key_with_a_new_type() {
    on_connection(|connection| {
        let strings: [&[u8]; 4] = [b"MATCH", b"changed", b"TYPE", b"string"];
        let hashes: [&[u8]; 4] = [b"MATCH", b"changed", b"TYPE", b"hash"];
        run(connection, "SET changed value", OK);
        assert_eq!(walk(connection, &strings).len(), 1);
        assert_eq!(walk(connection, &hashes).len(), 0);
        run(connection, "DEL changed", b":1\r\n");
        run(connection, "HSET changed a 1", b":1\r\n");
        assert_eq!(walk(connection, &strings).len(), 0);
        assert_eq!(walk(connection, &hashes).len(), 1);
    });
}

#[test]
fn expired_keys_do_not_appear() {
    on_connection(|connection| {
        for number in 0..200 {
            run(connection, &format!("SET expired:{number} value PX 1"), OK);
        }
        run(connection, "SET expired:later value EX 1000", OK);
        run(connection, "SET expired:never value", OK);
        sleep(Duration::from_millis(50));
        let expected = BTreeSet::from([b"expired:later".to_vec(), b"expired:never".to_vec()]);
        assert_eq!(walk(connection, &[b"MATCH", b"expired:*"]), expected);
        let options: [&[u8]; 4] = [b"MATCH", b"expired:*", b"TYPE", b"string"];
        assert_eq!(walk(connection, &options), expected);
    });
}

#[test]
fn cursors_never_given_out() {
    on_connection(|connection| {
        set_many(connection, "cursor", 0..300, 10);
        let expected = keys("cursor", 300);
        for cursor in [
            "1",
            "12345",
            "4294967296",
            "9223372036854775807",
            "9223372036854775808",
            "18446744073709551615",
        ] {
            let options: [&[u8]; 4] = [b"MATCH", b"cursor:*", b"COUNT", b"50"];
            let found = walk_from(connection, cursor.as_bytes(), &options);
            assert!(found.is_subset(&expected), "cursor {cursor}");
        }
        assert!(walk(connection, &[b"MATCH", b"cursor:*"]) == expected);
    });
}

#[test]
fn two_clients_walk_at_the_same_time() {
    on_connections(2, |connections| {
        set_many(&mut connections[0], "two", 0..1000, 10);
        let counts: [&[u8]; 2] = [b"3", b"40"];
        let mut cursors = [Some(b"0".to_vec()), Some(b"0".to_vec())];
        let mut all = [BTreeSet::new(), BTreeSet::new()];
        for _ in 0..MOST_STEPS {
            for client in 0..2 {
                if let Some(cursor) = &cursors[client] {
                    let options: [&[u8]; 4] = [b"MATCH", b"two:*", b"COUNT", counts[client]];
                    let (next, found) = scan(&mut connections[client], cursor, &options);
                    all[client].extend(found);
                    cursors[client] = Some(next).filter(|next| next != b"0");
                }
            }
            if cursors == [None, None] {
                break;
            }
        }
        assert!(cursors == [None, None], "the walks do not end");
        assert!(all[0] == keys("two", 1000));
        assert!(all[1] == keys("two", 1000));
    });
}

#[test]
fn options_in_any_order_repeated_and_in_small_letters() {
    on_connection(|connection| {
        run(connection, "SET option:a value", OK);
        run(connection, "HSET option:b a 1", b":1\r\n");
        let expected = BTreeSet::from([b"option:b".to_vec()]);
        for line in [
            "MATCH option:* COUNT 50 TYPE hash",
            "TYPE hash MATCH option:* COUNT 50",
            "COUNT 50 TYPE hash MATCH option:*",
            "count 50 type hash match option:*",
            "Count 50 tYPE Hash mAtCh option:*",
            "MATCH option:a MATCH option:* COUNT 1 COUNT 50 TYPE string TYPE hash",
        ] {
            let options: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            assert_eq!(walk(connection, &options), expected, "{line}");
        }
    });
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        set_many(connection, "resp3", 0..100, 10);
        connection.send(&request(&[b"HELLO", b"3"]));
        connection.send(&request(&[b"PING", b"after-hello"]));
        let mut reply = Vec::new();
        while !reply.ends_with(b"$11\r\nafter-hello\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        assert!(reply.starts_with(b"%"), "\"{}\"", reply.escape_ascii());
        let found = walk(connection, &[b"MATCH", b"resp3:*"]);
        assert!(found == keys("resp3", 100));
    });
}
