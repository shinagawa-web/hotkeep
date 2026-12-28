use support::{
    Connection, MISSING, OK, check, exchange, expect_list, expect_set, hgetall, on_connection,
    on_connections, request, run,
};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const OUT_OF_RANGE: &[u8] = b"-ERR value is out of range, value must between -9223372036854775807 and 9223372036854775807\r\n";
const SYNTAX_ERROR: &[u8] = b"-ERR syntax error\r\n";
const INVALID_CURSOR: &[u8] = b"-ERR invalid cursor\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const NOTHING_FOUND: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_DONE: &[u8] = b"*-1\r\n";
const SMALLEST: &str = "-9223372036854775808";
const WRONG_COUNTS: [&str; 9] = [
    "x",
    "",
    "1.5",
    "+1",
    "01",
    "-0",
    " 1",
    "9223372036854775808",
    "-9223372036854775809",
];

fn check_counts(connection: &mut Connection, key: &str) {
    for (name, arguments) in [
        ("smismember", &["", " KEY"][..]),
        ("srandmember", &[""]),
        ("smove", &["", " KEY", " KEY KEY", " KEY KEY a b"]),
        ("sinter", &[""]),
        ("sunion", &[""]),
        ("sdiff", &[""]),
        ("sinterstore", &["", " KEY"]),
        ("sunionstore", &["", " KEY"]),
        ("sdiffstore", &["", " KEY"]),
        ("sscan", &["", " KEY"]),
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        for arguments in arguments {
            let line = format!("{}{arguments}", name.to_uppercase());
            run(connection, &line.replace("KEY", key), error.as_bytes());
        }
    }
}

fn check_other_type(connection: &mut Connection, key: &str) {
    run(connection, "DEL errors-set errors-to", b":2\r\n");
    run(connection, "SADD errors-set a b", b":2\r\n");
    run(connection, "SADD errors-to x", b":1\r\n");
    for line in [
        "SMISMEMBER KEY a",
        "SMISMEMBER KEY a b",
        "SRANDMEMBER KEY",
        "SRANDMEMBER KEY 0",
        "SRANDMEMBER KEY 2",
        "SRANDMEMBER KEY -2",
        "SMOVE KEY errors-set a",
        "SMOVE KEY errors-none a",
        "SMOVE KEY KEY a",
        "SMOVE errors-set KEY a",
        "SMOVE errors-set KEY x",
        "SSCAN KEY 0",
        "SSCAN KEY 5 COUNT 10",
        "SSCAN KEY 0 MATCH",
        "SSCAN KEY 0 COUNT 0",
        "SSCAN KEY 0 COUNT x",
        "SSCAN KEY 0 WRONG",
    ] {
        run(connection, &line.replace("KEY", key), WRONG_TYPE);
    }
    for command in ["SINTER", "SUNION", "SDIFF"] {
        for sources in [
            "KEY",
            "KEY KEY",
            "KEY errors-set",
            "errors-set KEY",
            "KEY errors-none",
            "errors-none KEY",
            "errors-set errors-none KEY",
            "errors-none errors-none KEY errors-set",
            "errors-set errors-set KEY",
        ] {
            let sources = sources.replace("KEY", key);
            run(connection, &format!("{command} {sources}"), WRONG_TYPE);
            for target in ["errors-to", "errors-none", "errors-set", key] {
                let line = format!("{command}STORE {target} {sources}");
                run(connection, &line, WRONG_TYPE);
            }
        }
    }
    run(connection, &format!("SMOVE errors-none {key} a"), b":0\r\n");
    run(connection, "EXISTS errors-none", b":0\r\n");
    expect_set(connection, b"errors-set", &["a", "b"]);
    expect_set(connection, b"errors-to", &["x"]);
}

fn check_watch(prefix: &str, steps: &[(&str, &str, &[u8], &[u8])]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (watched, line, reply, result) in steps {
            for key in ["a", "b", "one", "string", "to"] {
                other.send(&request(&[b"DEL", format!("{prefix}-{key}").as_bytes()]));
                other.receive_exactly(4);
            }
            run(other, &format!("SADD {prefix}-a a b c"), b":3\r\n");
            run(other, &format!("SADD {prefix}-b c d"), b":2\r\n");
            run(other, &format!("SADD {prefix}-one a"), b":1\r\n");
            run(other, &format!("SET {prefix}-string value"), OK);
            run(watcher, &format!("WATCH {prefix}-{watched}"), OK);
            run(other, &line.replace('@', &format!("{prefix}-")), reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            println!("watching {watched} during {line}");
            run(watcher, "EXEC", result);
        }
    });
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        check_counts(connection, "count-none");
        run(connection, "EXISTS count-none", b":0\r\n");
        run(connection, "SADD count-set a b", b":2\r\n");
        check_counts(connection, "count-set");
        expect_set(connection, b"count-set", &["a", "b"]);
        run(connection, "SET count-string value", OK);
        check_counts(connection, "count-string");
        run(connection, "GET count-string", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn srandmember_with_wrong_counts() {
    on_connection(|connection| {
        run(connection, "SADD random-set a b", b":2\r\n");
        run(connection, "SET random-string value", OK);
        for key in ["random-set", "random-none", "random-string"] {
            for count in WRONG_COUNTS {
                let words = [b"SRANDMEMBER", key.as_bytes(), count.as_bytes()];
                exchange(connection, &request(&words), NOT_A_NUMBER);
            }
            run(
                connection,
                &format!("SRANDMEMBER {key} {SMALLEST}"),
                OUT_OF_RANGE,
            );
            for end in ["1 2", "x 2", "1 2 3"] {
                run(
                    connection,
                    &format!("SRANDMEMBER {key} {end}"),
                    SYNTAX_ERROR,
                );
            }
        }
        expect_set(connection, b"random-set", &["a", "b"]);
    });
}

#[test]
fn sscan_with_wrong_cursors() {
    on_connection(|connection| {
        run(connection, "SADD cursor-set a b", b":2\r\n");
        run(connection, "SET cursor-string value", OK);
        for key in ["cursor-set", "cursor-none", "cursor-string"] {
            for cursor in ["x", "", "-1", "1.5", "1x", "1 ", "18446744073709551616"] {
                let words = [b"SSCAN", key.as_bytes(), cursor.as_bytes()];
                exchange(connection, &request(&words), INVALID_CURSOR);
            }
            for options in ["COUNT 0", "COUNT x", "COUNT", "MATCH", "WRONG"] {
                let line = format!("SSCAN {key} x {options}");
                run(connection, &line, INVALID_CURSOR);
            }
        }
    });
}

#[test]
fn sscan_with_wrong_options() {
    on_connection(|connection| {
        run(connection, "SADD option-set a b", b":2\r\n");
        for (options, error) in [
            ("MATCH", SYNTAX_ERROR),
            ("COUNT", SYNTAX_ERROR),
            ("COUNT 0", SYNTAX_ERROR),
            ("COUNT -1", SYNTAX_ERROR),
            ("COUNT x", NOT_A_NUMBER),
            ("COUNT 1.5", NOT_A_NUMBER),
            ("COUNT 9223372036854775808", NOT_A_NUMBER),
            ("WRONG", SYNTAX_ERROR),
            ("WRONG 1", SYNTAX_ERROR),
            ("MATCH a COUNT", SYNTAX_ERROR),
            ("COUNT 5 MATCH", SYNTAX_ERROR),
            ("COUNT 0 COUNT 5", SYNTAX_ERROR),
            ("COUNT 5 COUNT 0", SYNTAX_ERROR),
            ("COUNT x WRONG", NOT_A_NUMBER),
            ("COUNT 0 COUNT x", SYNTAX_ERROR),
            ("WRONG COUNT x", SYNTAX_ERROR),
        ] {
            run(connection, &format!("SSCAN option-set 0 {options}"), error);
            let line = format!("SSCAN option-none 0 {options}");
            run(connection, &line, NOTHING_FOUND);
        }
        expect_set(connection, b"option-set", &["a", "b"]);
    });
}

#[test]
fn other_types_in_each_place() {
    on_connection(|connection| {
        run(connection, "SADD errors-set a", b":1\r\n");
        run(connection, "SADD errors-to a", b":1\r\n");
        run(connection, "SET errors-string a", OK);
        check_other_type(connection, "errors-string");
        run(connection, "GET errors-string", b"$1\r\na\r\n");
        run(connection, "HSET errors-hash a 5 b 6", b":2\r\n");
        check_other_type(connection, "errors-hash");
        hgetall(connection, b"errors-hash", &[("a", "5"), ("b", "6")]);
        run(connection, "RPUSH errors-list a b", b":2\r\n");
        check_other_type(connection, "errors-list");
        expect_list(connection, b"errors-list", &["a", "b"]);
        run(connection, "ZADD errors-sorted 1 a 2 b", b":2\r\n");
        check_other_type(connection, "errors-sorted");
        run(
            connection,
            "ZRANGE errors-sorted 0 -1",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        );
    });
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 24] = [
        ("SMISMEMBER inside-a a x", b"*2\r\n:1\r\n:0\r\n"),
        ("SINTER inside-a inside-b", b"*1\r\n$1\r\nb\r\n"),
        ("SDIFF inside-a inside-b", b"*1\r\n$1\r\na\r\n"),
        ("SUNION inside-none", EMPTY),
        ("SINTERSTORE inside-to inside-a inside-b", b":1\r\n"),
        ("SMEMBERS inside-to", b"*1\r\n$1\r\nb\r\n"),
        ("SRANDMEMBER inside-to", b"$1\r\nb\r\n"),
        ("SRANDMEMBER inside-to 5", b"*1\r\n$1\r\nb\r\n"),
        ("SRANDMEMBER inside-to x", NOT_A_NUMBER),
        ("SRANDMEMBER inside-to 1 2", SYNTAX_ERROR),
        ("SSCAN inside-to 0", b"*2\r\n$1\r\n0\r\n*1\r\n$1\r\nb\r\n"),
        ("SSCAN inside-to x", INVALID_CURSOR),
        ("SSCAN inside-to 0 COUNT 0", SYNTAX_ERROR),
        ("SUNIONSTORE inside-to inside-a inside-b", b":3\r\n"),
        ("SUNIONSTORE inside-to inside-string", WRONG_TYPE),
        ("SCARD inside-to", b":3\r\n"),
        ("SMOVE inside-a inside-to a", b":1\r\n"),
        ("SMOVE inside-a inside-to a", b":0\r\n"),
        ("SMOVE inside-a inside-string b", WRONG_TYPE),
        ("SMOVE inside-a inside-new b", b":1\r\n"),
        ("EXISTS inside-a", b":0\r\n"),
        ("SDIFFSTORE inside-to inside-new inside-b", b":0\r\n"),
        ("EXISTS inside-to", b":0\r\n"),
        ("SRANDMEMBER inside-to", MISSING),
    ];
    on_connection(|connection| {
        run(connection, "SADD inside-a a b", b":2\r\n");
        run(connection, "SADD inside-b b c", b":2\r\n");
        run(connection, "SET inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*24\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        expect_set(connection, b"inside-new", &["b"]);
        expect_set(connection, b"inside-b", &["b", "c"]);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "SMISMEMBER aborted",
        "SRANDMEMBER",
        "SMOVE aborted aborted",
        "SINTER",
        "SUNION",
        "SDIFF",
        "SINTERSTORE aborted",
        "SUNIONSTORE aborted",
        "SDIFFSTORE aborted",
        "SSCAN aborted",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("SADD aborted a", QUEUED),
            (wrong, error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn watch_sees_smove() {
    check_watch(
        "watch-move",
        &[
            ("a", "SMOVE @a @b a", b":1\r\n", NOT_DONE),
            ("b", "SMOVE @a @b a", b":1\r\n", NOT_DONE),
            ("to", "SMOVE @a @to a", b":1\r\n", NOT_DONE),
            ("one", "SMOVE @one @b a", b":1\r\n", NOT_DONE),
            ("a", "SMOVE @a @b c", b":1\r\n", NOT_DONE),
            ("b", "SMOVE @a @b c", b":1\r\n", DONE),
            ("a", "SMOVE @a @a a", b":1\r\n", DONE),
            ("a", "SMOVE @a @a x", b":0\r\n", DONE),
            ("a", "SMOVE @a @b x", b":0\r\n", DONE),
            ("b", "SMOVE @a @b x", b":0\r\n", DONE),
            ("to", "SMOVE @to @b a", b":0\r\n", DONE),
            ("a", "SMOVE @a @string a", WRONG_TYPE, DONE),
            ("string", "SMOVE @a @string a", WRONG_TYPE, DONE),
        ],
    );
}

#[test]
fn watch_sees_a_store() {
    check_watch(
        "watch-store",
        &[
            ("to", "SINTERSTORE @to @a @b", b":1\r\n", NOT_DONE),
            ("to", "SUNIONSTORE @to @a @b", b":4\r\n", NOT_DONE),
            ("to", "SDIFFSTORE @to @a @b", b":2\r\n", NOT_DONE),
            ("a", "SINTERSTORE @a @a", b":3\r\n", NOT_DONE),
            ("a", "SUNIONSTORE @a @a", b":3\r\n", NOT_DONE),
            ("a", "SDIFFSTORE @a @a @one", b":2\r\n", NOT_DONE),
            ("a", "SDIFFSTORE @a @a @a", b":0\r\n", NOT_DONE),
            ("string", "SINTERSTORE @string @to", b":0\r\n", NOT_DONE),
            ("string", "SUNIONSTORE @string @a", b":3\r\n", NOT_DONE),
            ("to", "SINTERSTORE @to @a @to", b":0\r\n", DONE),
            ("to", "SUNIONSTORE @to @to", b":0\r\n", DONE),
            ("to", "SDIFFSTORE @to @a @a", b":0\r\n", DONE),
            ("a", "SUNIONSTORE @to @a @b", b":4\r\n", DONE),
            ("b", "SINTERSTORE @to @a @b", b":1\r\n", DONE),
            ("a", "SUNIONSTORE @a @string", WRONG_TYPE, DONE),
            ("to", "SDIFFSTORE @to @a @string", WRONG_TYPE, DONE),
        ],
    );
}

#[test]
fn watch_does_not_see_reads() {
    let scanned = b"*2\r\n$1\r\n0\r\n*1\r\n$1\r\na\r\n";
    check_watch(
        "watch-read",
        &[
            ("one", "SMISMEMBER @one a", b"*1\r\n:1\r\n", DONE),
            ("one", "SRANDMEMBER @one", b"$1\r\na\r\n", DONE),
            ("one", "SRANDMEMBER @one 5", b"*1\r\n$1\r\na\r\n", DONE),
            ("one", "SINTER @one @a", b"*1\r\n$1\r\na\r\n", DONE),
            ("one", "SUNION @one @to", b"*1\r\n$1\r\na\r\n", DONE),
            ("one", "SDIFF @one @b", b"*1\r\n$1\r\na\r\n", DONE),
            ("one", "SSCAN @one 0", scanned, DONE),
        ],
    );
}
