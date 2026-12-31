use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, expect_members, key, on_connection, request, run, set, set_many};

fn expect_keys(connection: &mut Connection, pattern: &[u8], names: &[impl AsRef<[u8]>]) {
    println!("KEYS {}", pattern.escape_ascii());
    connection.send(&request(&[b"KEYS", pattern]));
    let start = format!("*{}\r\n", names.len());
    expect_members(connection, start.as_bytes(), names);
}

fn check_pattern(prefix: &str, names: &[&[u8]], cases: &[(&[u8], &[&[u8]])]) {
    let prefix = prefix.as_bytes();
    on_connection(|connection| {
        for name in names {
            set(connection, &[prefix, name].concat(), b"value");
        }
        for (pattern, expected) in cases {
            let expected: Vec<_> = expected
                .iter()
                .map(|name| [prefix, name].concat())
                .collect();
            expect_keys(connection, &[prefix, pattern].concat(), &expected);
        }
    });
}

#[test]
fn finds_every_key() {
    on_connection(|connection| {
        set_many(connection, "every", 0..5000, 10);
        let names: Vec<_> = (0..5000).map(|number| key("every", number)).collect();
        expect_keys(connection, b"every:*", &names);
        expect_keys(connection, b"every:123?", &names[1230..1240]);
        expect_keys(connection, b"every:4321", &names[4321..4322]);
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
        expect_keys(connection, b"", &[b""]);
    });
}

#[test]
fn every_type_once() {
    on_connection(|connection| {
        run(connection, "SET type:string value", OK);
        run(connection, "RPUSH type:list a b", b":2\r\n");
        run(connection, "SADD type:set a b", b":2\r\n");
        run(connection, "ZADD type:zset 1 a 2 b", b":2\r\n");
        run(connection, "HSET type:hash a 1 b 2", b":2\r\n");
        run(connection, "EXPIRE type:hash 5000", b":1\r\n");
        let names = [
            "type:string",
            "type:list",
            "type:set",
            "type:zset",
            "type:hash",
        ];
        expect_keys(connection, b"type:*", &names);
        run(connection, "RENAME type:set type:set-2", OK);
        run(connection, "COPY type:set-2 type:set-3", b":1\r\n");
        expect_keys(connection, b"type:set*", &["type:set-2", "type:set-3"]);
        run(connection, "DEL type:set-2", b":1\r\n");
        expect_keys(connection, b"type:set*", &["type:set-3"]);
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
        let names = ["expired:later", "expired:never"];
        expect_keys(connection, b"expired:*", &names);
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
        let names: Vec<_> = (0..100).map(|number| key("resp3", number)).collect();
        expect_keys(connection, b"resp3:*", &names);
        run(connection, "keys resp3:none*", b"*0\r\n");
    });
}

#[test]
fn a_name_without_wildcards_finds_no_expired_key() {
    on_connection(|connection| {
        run(connection, "SET one:expired value PX 1", OK);
        run(connection, "SET one:later value EX 1000", OK);
        sleep(Duration::from_millis(50));
        expect_keys(connection, b"one:expired", &[] as &[&str]);
        expect_keys(connection, b"one:later", &["one:later"]);
    });
}

#[test]
fn names_and_patterns_in_a_transaction() {
    on_connection(|connection| {
        run(connection, "SET inside:a value", OK);
        run(connection, "MULTI", OK);
        for command in [
            "KEYS inside:b",
            "SET inside:b value",
            "KEYS inside:b",
            "KEYS inside:?",
            "DEL inside:a",
            "KEYS inside:a",
            "KEYS inside:?",
        ] {
            run(connection, command, b"+QUEUED\r\n");
        }
        run(
            connection,
            "EXEC",
            b"*7\r\n*0\r\n+OK\r\n*1\r\n$8\r\ninside:b\r\n",
        );
        expect_members(connection, b"*2\r\n", &["inside:a", "inside:b"]);
        let rest = b":1\r\n*0\r\n*1\r\n$8\r\ninside:b\r\n";
        assert_eq!(connection.receive_exactly(rest.len()), rest);
    });
}
