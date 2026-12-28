use std::collections::HashSet;
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_members, expect_set, on_connection,
    request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const EMPTY_SET: &[u8] = b"~0\r\n";
const NULL: &[u8] = b"_\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const TOO_LARGE: &str = "9223372036854775808";
const TOO_SMALL: &str = "-9223372036854775809";
const WRONG_COUNTS: [&str; 10] = [
    "x", "", "1.5", "+1", "01", "-0", "-1", SMALLEST, TOO_LARGE, TOO_SMALL,
];
const TRIES: usize = 400;

fn letters(text: &str) -> Vec<&str> {
    text.split_terminator("").skip(1).collect()
}

fn check_set(key: &str, members: &str) {
    on_connection(|connection| expect_set(connection, key.as_bytes(), &letters(members)));
}

fn add(connection: &mut Connection, key: &str, members: &str) {
    let line = format!("SADD {key} {}", letters(members).join(" "));
    run(
        connection,
        &line,
        format!(":{}\r\n", members.len()).as_bytes(),
    );
}

fn pop(connection: &mut Connection, line: &str, start: &[u8], count: usize) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_reply(start);
    (0..count)
        .map(|_| {
            let reply = connection.receive_exactly(bulk(b"a").len());
            assert_eq!(reply, bulk(&reply[4..5]));
            char::from(reply[4])
        })
        .collect()
}

fn without(members: &str, popped: &str) -> String {
    let left: String = members.chars().filter(|m| !popped.contains(*m)).collect();
    assert_eq!(
        left.len() + popped.len(),
        members.len(),
        "{popped} popped from {members}"
    );
    left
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
fn missing_key() {
    check(&[
        ("SMEMBERS set-missing", EMPTY),
        ("SISMEMBER set-missing a", b":0\r\n"),
        ("SCARD set-missing", b":0\r\n"),
        ("SREM set-missing a", b":0\r\n"),
        ("SREM set-missing a b", b":0\r\n"),
        ("SPOP set-missing", MISSING),
        ("SPOP set-missing 0", EMPTY),
        ("SPOP set-missing 1", EMPTY),
        ("SPOP set-missing 5", EMPTY),
        (&format!("SPOP set-missing {LARGEST}"), EMPTY),
        ("EXISTS set-missing", b":0\r\n"),
    ]);
}

#[test]
fn sadd() {
    check(&[
        ("SADD set-add a", b":1\r\n"),
        ("SADD set-add a", b":0\r\n"),
        ("SADD set-add b c", b":2\r\n"),
        ("SADD set-add c d a e", b":2\r\n"),
        ("SADD set-add a b c", b":0\r\n"),
        ("SADD set-add f f f", b":1\r\n"),
        ("SCARD set-add", b":6\r\n"),
        ("EXISTS set-add", b":1\r\n"),
    ]);
    check_set("set-add", "abcdef");
}

#[test]
fn srem() {
    check(&[
        ("SADD set-remove a b c d e f", b":6\r\n"),
        ("SREM set-remove a", b":1\r\n"),
        ("SREM set-remove a", b":0\r\n"),
        ("SREM set-remove b c", b":2\r\n"),
        ("SREM set-remove c d x", b":1\r\n"),
        ("SREM set-remove e e e", b":1\r\n"),
        ("SREM set-remove x y", b":0\r\n"),
        ("SCARD set-remove", b":1\r\n"),
    ]);
    check_set("set-remove", "f");
}

#[test]
fn sismember() {
    check(&[
        ("SADD set-is a b", b":2\r\n"),
        ("SISMEMBER set-is a", b":1\r\n"),
        ("SISMEMBER set-is b", b":1\r\n"),
        ("SISMEMBER set-is c", b":0\r\n"),
        ("SISMEMBER set-is A", b":0\r\n"),
        ("SISMEMBER set-is ab", b":0\r\n"),
        ("SREM set-is a", b":1\r\n"),
        ("SISMEMBER set-is a", b":0\r\n"),
        ("SADD set-is a", b":1\r\n"),
        ("SISMEMBER set-is a", b":1\r\n"),
    ]);
}

#[test]
fn spop_without_a_count() {
    on_connection(|connection| {
        for (key, members) in [("set-pop", "abcde"), ("set-pop-numbers", "12345")] {
            add(connection, key, members);
            let mut left = members.to_string();
            while !left.is_empty() {
                let popped = pop(connection, &format!("SPOP {key}"), b"", 1);
                left = without(&left, &popped);
                expect_set(connection, key.as_bytes(), &letters(&left));
                let is_member = format!("SISMEMBER {key} {popped}");
                run(connection, &is_member, b":0\r\n");
            }
            run(connection, &format!("SPOP {key}"), MISSING);
        }
    });
}

#[test]
fn spop_with_a_count() {
    on_connection(|connection| {
        for (name, members) in [("letters", "abcdefghij"), ("numbers", "0123456789")] {
            for count in 1..=10 {
                let key = format!("set-count-{name}-{count}");
                add(connection, &key, members);
                let start = format!("*{count}\r\n");
                let line = format!("SPOP {key} {count}");
                let popped = pop(connection, &line, start.as_bytes(), count);
                let left = without(members, &popped);
                expect_set(connection, key.as_bytes(), &letters(&left));
                let length = format!(":{}\r\n", 10 - count);
                run(connection, &format!("SCARD {key}"), length.as_bytes());
            }
        }
    });
}

#[test]
fn spop_with_a_count_of_0() {
    check(&[("SADD set-zero a b", b":2\r\n"), ("SPOP set-zero 0", EMPTY)]);
    check_set("set-zero", "ab");
}

#[test]
fn spop_with_a_count_larger_than_the_set() {
    on_connection(|connection| {
        for count in ["4", "1000", LARGEST] {
            let key = format!("set-larger-{count}");
            add(connection, &key, "abc");
            let popped = pop(connection, &format!("SPOP {key} {count}"), b"*3\r\n", 3);
            assert_eq!(without("abc", &popped), "");
            run(connection, &format!("EXISTS {key}"), b":0\r\n");
        }
    });
}

#[test]
fn spop_with_a_wrong_count() {
    on_connection(|connection| {
        add(connection, "set-wrong-count", "ab");
        for count in WRONG_COUNTS {
            for key in ["set-wrong-count", "set-none"] {
                run(connection, &format!("SPOP {key} {count}"), NOT_A_COUNT);
            }
        }
        expect_set(connection, b"set-wrong-count", &["a", "b"]);
    });
}

#[test]
fn spop_takes_every_member_at_some_time() {
    on_connection(|connection| {
        for (name, members) in [("letters", "abcdefghij"), ("numbers", "0123456789")] {
            for (end, start, count) in [("", "", 1), (" 1", "*1\r\n", 1), (" 3", "*3\r\n", 3)] {
                let key = format!("set-random-{name}{}", end.trim());
                add(connection, &key, members);
                let mut seen = HashSet::new();
                for _ in 0..TRIES {
                    let line = format!("SPOP {key}{end}");
                    let popped = pop(connection, &line, start.as_bytes(), count);
                    add(connection, &key, &popped);
                    seen.extend(popped.chars());
                }
                assert_eq!(seen.len(), 10, "SPOP{end} only took {seen:?}");
            }
        }
    });
}

#[test]
fn spop_takes_different_members_of_a_larger_set() {
    let members: Vec<_> = (100..1000).map(|number| format!("m{number}")).collect();
    on_connection(|connection| {
        let line = format!("SADD set-random-larger {}", members.join(" "));
        run(connection, &line, b":900\r\n");
        let mut seen = HashSet::new();
        for _ in 0..TRIES {
            connection.send(&request(&[b"SPOP", b"set-random-larger"]));
            let reply = connection.receive_exactly(bulk(b"m100").len());
            let member = reply[4..8].to_vec();
            let add = request(&[b"SADD", b"set-random-larger", &member]);
            exchange(connection, &add, b":1\r\n");
            seen.insert(member);
        }
        assert!(seen.len() > 20, "SPOP only took {} members", seen.len());
        expect_set(connection, b"set-random-larger", &members);
    });
}

#[test]
fn the_key_goes_with_its_last_member() {
    let popped = b"*1\r\n$1\r\na\r\n";
    on_connection(|connection| {
        for (number, (last, reply)) in [
            ("SREM KEY a", &b":1\r\n"[..]),
            ("SREM KEY x a a", b":1\r\n"),
            ("SPOP KEY", b"$1\r\na\r\n"),
            ("SPOP KEY 1", popped),
            ("SPOP KEY 9", popped),
        ]
        .into_iter()
        .enumerate()
        {
            for (line, reply) in [
                ("SADD KEY a", &b":1\r\n"[..]),
                (last, reply),
                ("EXISTS KEY", b":0\r\n"),
                ("SCARD KEY", b":0\r\n"),
                ("SMEMBERS KEY", EMPTY),
                ("SET KEY value NX", OK),
                ("GET KEY", b"$5\r\nvalue\r\n"),
            ] {
                let key = format!("set-last-{number}");
                run(connection, &line.replace("KEY", &key), reply);
            }
        }
    });
}

#[test]
fn members_that_are_numbers() {
    let members = [
        "1", "01", "+1", "1.0", "-1", "0", "-0", "00", "1e0", LARGEST, SMALLEST, TOO_LARGE,
        TOO_SMALL,
    ];
    on_connection(|connection| {
        for (number, member) in members.iter().enumerate() {
            run(
                connection,
                &format!("SISMEMBER set-numbers {member}"),
                b":0\r\n",
            );
            run(connection, &format!("SADD set-numbers {member}"), b":1\r\n");
            run(connection, &format!("SADD set-numbers {member}"), b":0\r\n");
            expect_set(connection, b"set-numbers", &members[..=number]);
        }
        run(connection, "SREM set-numbers 1 -0", b":2\r\n");
        run(connection, "SISMEMBER set-numbers 1", b":0\r\n");
        run(connection, "SISMEMBER set-numbers 01", b":1\r\n");
        run(connection, "SISMEMBER set-numbers 0", b":1\r\n");
        run(connection, "SCARD set-numbers", b":11\r\n");
    });
}

#[test]
fn many_numbers_and_then_a_word() {
    let mut members: Vec<_> = (-700..700).map(|number| number.to_string()).collect();
    on_connection(|connection| {
        let requests: Vec<_> = members
            .iter()
            .map(|member| request(&[b"SADD", b"set-growing", member.as_bytes()]))
            .collect();
        exchange(connection, &requests.concat(), &b":1\r\n".repeat(1400));
        expect_set(connection, b"set-growing", &members);
        run(connection, "SADD set-growing word 5 701", b":2\r\n");
        members.extend(["word".into(), "701".into()]);
        expect_set(connection, b"set-growing", &members);
        run(connection, "SREM set-growing word -700 702", b":2\r\n");
        run(connection, "SCARD set-growing", b":1400\r\n");
    });
}

#[test]
fn empty_names_and_members() {
    on_connection(|connection| {
        let add = request(&[b"SADD", b"", b"", b"a", b""]);
        exchange(connection, &add, b":2\r\n");
        expect_set(connection, b"", &["", "a"]);
        let is_member = request(&[b"SISMEMBER", b"", b""]);
        exchange(connection, &is_member, b":1\r\n");
        exchange(connection, &request(&[b"SREM", b"", b"a"]), b":1\r\n");
        exchange(connection, &is_member, b":1\r\n");
        exchange(connection, &request(&[b"SPOP", b""]), &bulk(b""));
        exchange(connection, &is_member, b":0\r\n");
    });
}

#[test]
fn binary_names_and_members() {
    let every: Vec<u8> = (0..=255).collect();
    let members: [&[u8]; 6] = [&every, b"$-1\r\n", b"\0", b"\0\0", b"\xfe\x80\r\n", b"\xff"];
    on_connection(|connection| {
        let mut words: Vec<&[u8]> = vec![b"SADD", &every];
        words.extend(members);
        exchange(connection, &request(&words), b":6\r\n");
        expect_set(connection, &every, &members);
        for member in members {
            let is_member = request(&[b"SISMEMBER", &every, member]);
            exchange(connection, &is_member, b":1\r\n");
        }
        let remove = request(&[b"SREM", &every, b"\0", &every]);
        exchange(connection, &remove, b":2\r\n");
        connection.send(&request(&[b"SPOP", &every, b"9"]));
        let left = [members[1], members[3], members[4], members[5]];
        expect_members(connection, b"*4\r\n", &left);
    });
}

#[test]
fn members_of_many_sizes() {
    let sizes = [1, 63, 64, 65, 127, 128, 4095, 4096, 16_384, 70_000];
    let members: Vec<_> = sizes.iter().map(|size| vec![b'v'; *size]).collect();
    on_connection(|connection| {
        for member in &members {
            let add = request(&[b"SADD", b"set-sizes", member]);
            exchange(connection, &[&add[..], &add].concat(), b":1\r\n:0\r\n");
        }
        expect_set(connection, b"set-sizes", &members);
        for member in &members {
            let remove = request(&[b"SREM", b"set-sizes", member]);
            exchange(connection, &remove, b":1\r\n");
        }
        run(connection, "EXISTS set-sizes", b":0\r\n");
    });
}

#[test]
fn small_letters() {
    check(&[
        ("sadd set-small a A b", b":3\r\n"),
        ("srem set-small A", b":1\r\n"),
        ("scard set-small", b":2\r\n"),
        ("sismember set-small a", b":1\r\n"),
        ("sIsMember set-small A", b":0\r\n"),
        ("srem set-small b", b":1\r\n"),
        ("smembers set-small", b"*1\r\n$1\r\na\r\n"),
        ("spop set-small", b"$1\r\na\r\n"),
        ("spop set-small 1", EMPTY),
    ]);
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"SADD set-inline a a\r\n", b":1\r\n");
        exchange(connection, b"SPOP set-inline\r\n", b"$1\r\na\r\n");
    });
}

#[test]
fn on_another_connection() {
    check(&[("SADD set-shared a b", b":2\r\n")]);
    check_set("set-shared", "ab");
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "SADD set-hello a b c d", b":4\r\n");
        connection.send(&request(&[b"SMEMBERS", b"set-hello"]));
        expect_members(connection, b"~4\r\n", &["a", "b", "c", "d"]);
        run(connection, "SISMEMBER set-hello a", b":1\r\n");
        run(connection, "SISMEMBER set-hello x", b":0\r\n");
        run(connection, "SPOP set-hello 0", EMPTY_SET);
        let popped = pop(connection, "SPOP set-hello", b"", 1);
        let left = without("abcd", &popped);
        let popped = pop(connection, "SPOP set-hello 1", b"~1\r\n", 1);
        let left = without(&left, &popped);
        let popped = pop(connection, "SPOP set-hello 9", b"~2\r\n", 2);
        assert_eq!(without(&left, &popped), "");
        for (line, reply) in [
            ("SCARD set-hello", &b":0\r\n"[..]),
            ("SREM set-hello a", b":0\r\n"),
            ("SMEMBERS set-hello", EMPTY_SET),
            ("SPOP set-hello", NULL),
            ("SPOP set-hello 0", EMPTY_SET),
            ("SPOP set-hello 2", EMPTY_SET),
            ("SPOP set-hello x", NOT_A_COUNT),
        ] {
            run(connection, line, reply);
        }
    });
}
