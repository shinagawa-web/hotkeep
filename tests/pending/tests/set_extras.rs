use std::collections::BTreeSet;
use std::thread::scope;
use support::{
    Connection, MISSING, bulk, check, exchange, expect_members, expect_seconds_left, expect_set,
    key, on_connection, on_connections, request, run,
};

type Members = BTreeSet<Vec<u8>>;

const EMPTY: &[u8] = b"*0\r\n";
const LARGEST: &str = "9223372036854775807";
const TRIES: usize = 400;
const ROUNDS: usize = 200;
const MOST_STEPS: usize = 100_000;

fn members(name: &str, count: usize) -> Members {
    (0..count).map(|number| key(name, number)).collect()
}

fn with_all(connection: &mut Connection, command: &str, set: &str, members: &Members) {
    let mut words = vec![command.as_bytes(), set.as_bytes()];
    words.extend(members.iter().map(Vec::as_slice));
    let reply = format!(":{}\r\n", members.len());
    exchange(connection, &request(&words), reply.as_bytes());
}

fn add(connection: &mut Connection, set: &str, members: &Members) {
    with_all(connection, "SADD", set, members);
}

fn expect_all(connection: &mut Connection, set: &str, members: &Members) {
    let members: Vec<_> = members.iter().collect();
    expect_set(connection, set.as_bytes(), &members);
}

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

fn read_array(connection: &mut Connection) -> Vec<Vec<u8>> {
    let count = read_length(connection, b'*');
    (0..count).map(|_| read_bulk(connection)).collect()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split_whitespace().map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn random(connection: &mut Connection, set: &str, count: &str) -> Vec<Vec<u8>> {
    send(connection, &format!("SRANDMEMBER {set} {count}"));
    match count {
        "" => vec![read_bulk(connection)],
        _ => read_array(connection),
    }
}

fn step(connection: &mut Connection, arguments: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
    connection.send(&request(arguments));
    assert_eq!(read_length(connection, b'*'), 2);
    (read_bulk(connection), read_array(connection))
}

fn sscan(
    connection: &mut Connection,
    set: &str,
    cursor: &[u8],
    options: &str,
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut arguments = vec![b"SSCAN", set.as_bytes(), cursor];
    arguments.extend(options.split_whitespace().map(str::as_bytes));
    step(connection, &arguments)
}

fn walk_from(connection: &mut Connection, set: &str, start: &[u8], options: &str) -> Vec<Vec<u8>> {
    let mut cursor = start.to_vec();
    let mut all = Vec::new();
    for _ in 0..MOST_STEPS {
        let (next, found) = sscan(connection, set, &cursor, options);
        all.extend(found);
        if next == b"0" {
            return all;
        }
        cursor = next;
    }
    panic!("the walk does not end");
}

fn walk(connection: &mut Connection, set: &str, options: &str) -> Members {
    let found = walk_from(connection, set, b"0", options);
    found.into_iter().collect()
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
fn smismember() {
    check(&[
        ("SADD is-many a b 5", b":3\r\n"),
        ("SMISMEMBER is-many a", b"*1\r\n:1\r\n"),
        ("SMISMEMBER is-many x", b"*1\r\n:0\r\n"),
        (
            "SMISMEMBER is-many a x a b 5 05 A",
            b"*7\r\n:1\r\n:0\r\n:1\r\n:1\r\n:1\r\n:0\r\n:0\r\n",
        ),
        ("smIsMember is-many b", b"*1\r\n:1\r\n"),
        ("SMISMEMBER is-none a b", b"*2\r\n:0\r\n:0\r\n"),
        ("EXISTS is-none", b":0\r\n"),
        ("SCARD is-many", b":3\r\n"),
    ]);
}

#[test]
fn smismember_of_a_large_set() {
    let present = members("m", 1000);
    let mut words = vec![&b"SMISMEMBER"[..], b"is-large"];
    let absent = members("x", 1000);
    for (present, absent) in present.iter().zip(&absent) {
        words.extend([&present[..], absent]);
    }
    let reply = [&b"*2000\r\n"[..], &b":1\r\n:0\r\n".repeat(1000)].concat();
    on_connection(|connection| {
        add(connection, "is-large", &present);
        exchange(connection, &request(&words), &reply);
    });
}

#[test]
fn smismember_with_binary_and_empty_members() {
    let long = vec![b'v'; 20_000];
    on_connection(|connection| {
        let add = request(&[b"SADD", b"is-binary", b"", b"\0\xff\r\n", &long]);
        exchange(connection, &add, b":3\r\n");
        let ask = request(&[
            b"SMISMEMBER",
            b"is-binary",
            b"\0",
            b"",
            b"\0\xff\r\n",
            &long[1..],
            &long,
        ]);
        let reply = b"*5\r\n:0\r\n:1\r\n:1\r\n:0\r\n:1\r\n";
        exchange(connection, &ask, reply);
    });
}

#[test]
fn srandmember_of_a_missing_key() {
    check(&[
        ("SRANDMEMBER random-none", MISSING),
        ("SRANDMEMBER random-none 0", EMPTY),
        ("SRANDMEMBER random-none 1", EMPTY),
        ("SRANDMEMBER random-none -1", EMPTY),
        (&format!("SRANDMEMBER random-none {LARGEST}"), EMPTY),
        (&format!("SRANDMEMBER random-none -{LARGEST}"), EMPTY),
        ("EXISTS random-none", b":0\r\n"),
    ]);
}

#[test]
fn srandmember_with_a_positive_count() {
    on_connection(|connection| {
        for (set, size) in [("positive-small", 10), ("positive-large", 1000)] {
            let all = members("m", size);
            add(connection, set, &all);
            for count in [0, 1, 2, 5, 9, 10, 11, 300, 700, 999, 1000, 1001, 100_000] {
                let found = random(connection, set, &count.to_string());
                assert_eq!(found.len(), size.min(count));
                let different: Members = found.into_iter().collect();
                assert_eq!(different.len(), size.min(count), "a member came twice");
                assert!(different.is_subset(&all));
            }
            let found = random(connection, set, LARGEST);
            assert_eq!(found.len(), size);
            assert!(found.into_iter().collect::<Members>() == all);
            expect_all(connection, set, &all);
        }
    });
}

#[test]
fn srandmember_with_a_negative_count() {
    on_connection(|connection| {
        for (set, size) in [("negative-small", 10), ("negative-large", 1000)] {
            let all = members("m", size);
            add(connection, set, &all);
            for count in [1, 2, 10, 11, 1000, 20_000] {
                let found = random(connection, set, &format!("-{count}"));
                assert_eq!(found.len(), count);
                assert!(found.iter().all(|member| all.contains(member)));
            }
            expect_all(connection, set, &all);
        }
        run(connection, "SADD negative-one a", b":1\r\n");
        let same = [&b"*5\r\n"[..], &bulk(b"a").repeat(5)].concat();
        run(connection, "SRANDMEMBER negative-one -5", &same);
    });
}

#[test]
fn srandmember_gives_every_member_at_some_time() {
    on_connection(|connection| {
        let all = members("m", 10);
        let mut numbers: Members = (0..10).map(|n| n.to_string().into_bytes()).collect();
        add(connection, "every-words", &all);
        add(connection, "every-numbers", &numbers);
        for (set, all) in [("every-words", &all), ("every-numbers", &numbers)] {
            for count in ["", "1", "3", "-1", "-3"] {
                let mut seen = Members::new();
                for _ in 0..TRIES {
                    seen.extend(random(connection, set, count));
                }
                assert!(seen == *all, "count \"{count}\" only gave {}", seen.len());
            }
        }
        numbers.clear();
        let all = members("m", 200);
        add(connection, "every-large", &all);
        for count in ["20", "150", "-20"] {
            for _ in 0..TRIES {
                numbers.extend(random(connection, "every-large", count));
            }
            assert!(numbers == all, "count {count} only gave {}", numbers.len());
            numbers.clear();
        }
    });
}

#[test]
fn srandmember_keeps_the_set_and_its_expiry() {
    on_connection(|connection| {
        let all = members("m", 3);
        add(connection, "random-ttl", &all);
        run(connection, "EXPIRE random-ttl 5000", b":1\r\n");
        for count in ["", "0", "1", "3", "9", "-9"] {
            random(connection, "random-ttl", count);
            expect_all(connection, "random-ttl", &all);
            expect_seconds_left(connection, "random-ttl", 5000);
        }
    });
}

#[test]
fn srandmember_and_the_others_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("SADD three a b", &b":2\r\n"[..]),
            ("SMISMEMBER three a x", b"*2\r\n:1\r\n:0\r\n"),
            ("SRANDMEMBER three-none", b"_\r\n"),
            ("SRANDMEMBER three-none 2", EMPTY),
            ("SRANDMEMBER three-none -2", EMPTY),
            ("SRANDMEMBER three 0", EMPTY),
            ("SMOVE three three-to a", b":1\r\n"),
            ("SMOVE three three-to a", b":0\r\n"),
            ("SRANDMEMBER three", b"$1\r\nb\r\n"),
            ("SRANDMEMBER three 2", b"*1\r\n$1\r\nb\r\n"),
            ("SRANDMEMBER three -2", b"*2\r\n$1\r\nb\r\n$1\r\nb\r\n"),
            ("SSCAN three 0", b"*2\r\n$1\r\n0\r\n*1\r\n$1\r\nb\r\n"),
            ("SSCAN three-none 0", b"*2\r\n$1\r\n0\r\n*0\r\n"),
        ] {
            run(connection, line, reply);
        }
        add(connection, "three", &members("m", 9));
        send(connection, "SRANDMEMBER three 20");
        let mut all: Vec<_> = members("m", 9).into_iter().collect();
        all.push(b"b".to_vec());
        expect_members(connection, b"*10\r\n", &all);
        let large = members("m", 1000);
        add(connection, "three-large", &large);
        assert!(walk(connection, "three-large", "") == large);
    });
}

#[test]
fn smove() {
    on_connection(|connection| {
        for (line, reply) in [
            ("SADD move-from a b c", &b":3\r\n"[..]),
            ("SMOVE move-from move-to a", b":1\r\n"),
            ("SMOVE move-from move-to a", b":0\r\n"),
            ("SMOVE move-from move-to x", b":0\r\n"),
            ("SMOVE move-none move-to a", b":0\r\n"),
            ("SMOVE move-none move-nowhere a", b":0\r\n"),
            ("SMOVE move-from move-nowhere x", b":0\r\n"),
            ("EXISTS move-none move-nowhere", b":0\r\n"),
            ("SADD move-to b", b":1\r\n"),
            ("smove move-from move-to b", b":1\r\n"),
        ] {
            run(connection, line, reply);
        }
        expect_set(connection, b"move-from", &["c"]);
        expect_set(connection, b"move-to", &["a", "b"]);
        run(connection, "SMOVE move-from move-to c", b":1\r\n");
        run(connection, "EXISTS move-from", b":0\r\n");
        expect_set(connection, b"move-to", &["a", "b", "c"]);
        run(connection, "SET move-from value NX", b"+OK\r\n");
    });
}

#[test]
fn smove_onto_the_same_set() {
    on_connection(|connection| {
        run(connection, "SADD same a", b":1\r\n");
        run(connection, "EXPIRE same 5000", b":1\r\n");
        run(connection, "SMOVE same same a", b":1\r\n");
        run(connection, "SMOVE same same x", b":0\r\n");
        run(connection, "SMOVE same-none same-none x", b":0\r\n");
        expect_set(connection, b"same", &["a"]);
        expect_seconds_left(connection, "same", 5000);
        let large = members("m", 1000);
        add(connection, "same-large", &large);
        run(connection, "SMOVE same-large same-large m:7", b":1\r\n");
        run(connection, "SMOVE same-large same-large x", b":0\r\n");
        expect_all(connection, "same-large", &large);
    });
}

#[test]
fn smove_and_the_expiry() {
    on_connection(|connection| {
        for (line, reply) in [
            ("SADD late-from a b c", &b":3\r\n"[..]),
            ("SADD late-to x", b":1\r\n"),
            ("EXPIRE late-from 5000", b":1\r\n"),
            ("SMOVE late-from late-to a", b":1\r\n"),
            ("TTL late-to", b":-1\r\n"),
            ("SMOVE late-from late-new b", b":1\r\n"),
            ("TTL late-new", b":-1\r\n"),
        ] {
            run(connection, line, reply);
        }
        expect_seconds_left(connection, "late-from", 5000);
        run(connection, "SMOVE late-to late-from a", b":1\r\n");
        run(connection, "SMOVE late-to late-from x", b":1\r\n");
        expect_seconds_left(connection, "late-from", 5000);
        for member in ["a", "x", "c"] {
            let line = format!("SMOVE late-from late-new {member}");
            run(connection, &line, b":1\r\n");
        }
        run(connection, "SADD late-from a", b":1\r\n");
        run(connection, "TTL late-from", b":-1\r\n");
    });
}

#[test]
fn smove_between_small_and_large_sets() {
    on_connection(|connection| {
        let sizes = [("small", 10), ("large", 1000)];
        for (from, few) in sizes {
            for (to, many) in sizes {
                let [from, to] = [format!("size-{from}-{to}-a"), format!("size-{from}-{to}-b")];
                let mut left = members("a", few);
                let mut right = members("b", many);
                add(connection, &from, &left);
                add(connection, &to, &right);
                for number in 0..few / 2 {
                    let member = format!("a:{number}");
                    run(
                        connection,
                        &format!("SMOVE {from} {to} {member}"),
                        b":1\r\n",
                    );
                    left.remove(member.as_bytes());
                    right.insert(member.into_bytes());
                }
                expect_all(connection, &from, &left);
                expect_all(connection, &to, &right);
            }
        }
    });
}

#[test]
fn smove_makes_a_small_set_large() {
    on_connection(|connection| {
        let mut expected = members("m", 128);
        add(connection, "grow-from", &members("n", 3));
        add(connection, "grow-to", &expected);
        for number in 0..3 {
            let line = format!("SMOVE grow-from grow-to n:{number}");
            run(connection, &line, b":1\r\n");
            expected.insert(key("n", number));
            expect_all(connection, "grow-to", &expected);
        }
        let long = vec![b'v'; 20_000];
        exchange(
            connection,
            &request(&[b"SADD", b"long-from", &long]),
            b":1\r\n",
        );
        run(connection, "SADD long-to a 5", b":2\r\n");
        let smove = request(&[b"SMOVE", b"long-from", b"long-to", &long]);
        exchange(connection, &smove, b":1\r\n");
        expect_set(connection, b"long-to", &[&long[..], b"a", b"5"]);
        run(connection, "EXISTS long-from", b":0\r\n");
    });
}

#[test]
fn many_clients_move_in_opposite_directions() {
    let all = members("m", 200);
    on_connections(8, |connections| {
        add(&mut connections[0], "turn-a", &all);
        scope(|scope| {
            for (client, connection) in connections.iter_mut().enumerate() {
                let direction = ["turn-a turn-b", "turn-b turn-a"][client % 2];
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        let number = (round * (client + 1)) % 200;
                        send(connection, &format!("SMOVE {direction} m:{number}"));
                        let reply = connection.receive_exactly(4);
                        assert!([b":0\r\n", b":1\r\n"].iter().any(|known| reply == *known));
                    }
                });
            }
        });
        let connection = &mut connections[0];
        let mut found = Vec::new();
        for set in ["turn-a", "turn-b"] {
            send(connection, &format!("SMEMBERS {set}"));
            found.extend(read_array(connection));
        }
        assert_eq!(found.len(), 200);
        assert!(found.into_iter().collect::<Members>() == all);
    });
}

#[test]
fn sscan_of_a_small_set_gives_each_member_once() {
    on_connection(|connection| {
        let expected = members("m", 10);
        add(connection, "scan-small", &expected);
        for options in ["", "COUNT 1", "COUNT 3", "COUNT 1000000", "MATCH m:*"] {
            let mut found = walk_from(connection, "scan-small", b"0", options);
            found.sort();
            assert!(found.iter().eq(&expected), "{options}");
        }
    });
}

#[test]
fn sscan_of_other_sets_gives_every_member() {
    on_connection(|connection| {
        let numbers = |count: usize| (0..count).map(|n| n.to_string().into_bytes()).collect();
        let long = (0..40)
            .map(|n| format!("{n:0>20000}").into_bytes())
            .collect();
        let sets: [(&str, Members); 5] = [
            ("scan-large", members("m", 5000)),
            ("scan-edge", members("m", 129)),
            ("scan-numbers", numbers(20)),
            ("scan-many-numbers", numbers(2000)),
            ("scan-long", long),
        ];
        for (set, expected) in sets {
            add(connection, set, &expected);
            for options in ["", "COUNT 1", "COUNT 700", "COUNT 9223372036854775807"] {
                let found = walk(connection, set, options);
                assert!(found == expected, "{set} {options}");
            }
        }
    });
}

#[test]
fn sscan_with_patterns() {
    on_connection(|connection| {
        run(connection, "SADD scan-pattern a b ab a*c [d]", b":5\r\n");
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
                let found = walk(connection, "scan-pattern", &format!("MATCH {pattern}"));
                let expected = expected.iter().map(|name| name.as_bytes());
                assert!(found.iter().eq(expected), "{pattern}");
            }
            if walk(connection, "scan-pattern", "").len() == 5 {
                add(connection, "scan-pattern", &members("filler", 2000));
            }
        }
    });
}

#[test]
fn sscan_with_binary_and_empty_members_and_patterns() {
    on_connection(|connection| {
        let expected = Members::from([b"".to_vec(), b"\0\xff\r\n".to_vec(), b"a".to_vec()]);
        add(connection, "scan-binary", &expected);
        assert_eq!(walk(connection, "scan-binary", ""), expected);
        for (pattern, member) in [(&b"?\xff*"[..], &b"\0\xff\r\n"[..]), (b"", b"")] {
            let mut cursor = b"0".to_vec();
            let mut all = Members::new();
            for _ in 0..MOST_STEPS {
                let arguments = [b"SSCAN", &b"scan-binary"[..], &cursor, b"MATCH", pattern];
                let (next, found) = step(connection, &arguments);
                all.extend(found);
                cursor = next;
                if cursor == b"0" {
                    break;
                }
            }
            assert!(all.iter().eq([member]));
        }
    });
}

#[test]
fn sscan_finds_members_that_stay_while_others_come_and_go() {
    on_connection(|connection| {
        for (set, stay, others, count) in [
            ("scan-changing", 1000, 4000, 10),
            ("scan-changing-small", 10, 2000, 1),
        ] {
            let staying = members("stay", stay);
            let leaving = members("leave", others);
            let options = format!("COUNT {count}");
            add(connection, set, &staying);
            let mut cursor = b"0".to_vec();
            let mut all = Members::new();
            for number in 0..MOST_STEPS {
                if number < 40 && number % 10 == 0 {
                    add(connection, set, &leaving);
                }
                if number < 40 && number % 10 == 5 {
                    with_all(connection, "SREM", set, &leaving);
                }
                let (next, found) = sscan(connection, set, &cursor, &options);
                all.extend(found);
                cursor = next;
                if cursor == b"0" {
                    break;
                }
            }
            assert!(cursor == b"0", "the walk does not end");
            all.retain(|member| member.starts_with(b"stay:"));
            assert!(all == staying);
        }
    });
}

#[test]
fn sscan_while_most_members_are_removed() {
    on_connection(|connection| {
        let staying = members("stay", 50);
        let leaving = members("leave", 5000);
        add(connection, "scan-shrinking", &staying);
        add(connection, "scan-shrinking", &leaving);
        let (cursor, mut all) = sscan(connection, "scan-shrinking", b"0", "COUNT 1000");
        with_all(connection, "SREM", "scan-shrinking", &leaving);
        if cursor != b"0" {
            all.extend(walk_from(connection, "scan-shrinking", &cursor, ""));
        }
        let mut all: Members = all.into_iter().collect();
        all.retain(|member| member.starts_with(b"stay:"));
        assert!(all == staying);
        assert!(walk(connection, "scan-shrinking", "") == staying);
    });
}

#[test]
fn sscan_of_a_missing_key() {
    on_connection(|connection| {
        let empty = b"*2\r\n$1\r\n0\r\n*0\r\n";
        run(connection, "SSCAN scan-none 0", empty);
        run(connection, "SSCAN scan-none 77", empty);
        run(connection, "SSCAN scan-none 0 COUNT 5 MATCH a", empty);
        run(connection, "SADD scan-none a", b":1\r\n");
        run(connection, "SREM scan-none a", b":1\r\n");
        run(connection, "SSCAN scan-none 0", empty);
        run(connection, "EXISTS scan-none", b":0\r\n");
    });
}

#[test]
fn sscan_with_cursors_never_given_out() {
    on_connection(|connection| {
        for (set, count) in [("scan-cursor-small", 10), ("scan-cursor-large", 2000)] {
            let expected = members("m", count);
            add(connection, set, &expected);
            for cursor in ["1", "12345", "9223372036854775808", "18446744073709551615"] {
                let found = walk_from(connection, set, cursor.as_bytes(), "COUNT 50");
                let found: Members = found.into_iter().collect();
                assert!(found.is_subset(&expected), "cursor {cursor}");
            }
            assert!(walk(connection, set, "") == expected);
        }
    });
}

#[test]
fn sscan_by_two_clients_at_the_same_time() {
    on_connections(2, |connections| {
        let expected = members("m", 1000);
        add(&mut connections[0], "scan-two", &expected);
        let mut cursors = [Some(b"0".to_vec()), Some(b"0".to_vec())];
        let mut all = [Members::new(), Members::new()];
        for _ in 0..MOST_STEPS {
            for client in 0..2 {
                if let Some(cursor) = &cursors[client] {
                    let options = ["COUNT 3", "COUNT 40"][client];
                    let (next, found) =
                        sscan(&mut connections[client], "scan-two", cursor, options);
                    all[client].extend(found);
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
fn sscan_options_in_any_order_repeated_and_in_small_letters() {
    on_connection(|connection| {
        run(connection, "SADD scan-options a b", b":2\r\n");
        for options in [
            "MATCH b COUNT 50",
            "COUNT 50 MATCH b",
            "count 50 match b",
            "MATCH a COUNT 1 mAtCh b COUNT 50",
        ] {
            let found = walk(connection, "scan-options", options);
            assert!(found.iter().eq([b"b"]), "{options}");
        }
    });
}
