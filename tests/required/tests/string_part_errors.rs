use support::{
    Connection, MISSING, OK, check, expect_seconds_left, on_connection, on_connections, request,
    run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const OFFSET: &[u8] = b"-ERR offset is out of range\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const GETEX_TIME: &[u8] = b"-ERR invalid expire time in 'getex' command\r\n";
const PSETEX_TIME: &[u8] = b"-ERR invalid expire time in 'psetex' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const FIVE: &[u8] = b"$1\r\n5\r\n";

const WRONG_COUNTS: [&str; 29] = [
    "APPEND",
    "APPEND count",
    "APPEND count a b",
    "STRLEN",
    "STRLEN count count",
    "GETEX",
    "GETSET",
    "GETSET count",
    "GETSET count a b",
    "MSETNX",
    "MSETNX count",
    "PSETEX",
    "PSETEX count",
    "PSETEX count 5000",
    "PSETEX count 5000 a b",
    "INCRBYFLOAT",
    "INCRBYFLOAT count",
    "INCRBYFLOAT count 1 2",
    "GETRANGE",
    "GETRANGE count",
    "GETRANGE count 0",
    "GETRANGE count 0 1 2",
    "SETRANGE",
    "SETRANGE count",
    "SETRANGE count 0",
    "SETRANGE count 0 a b",
    "append count",
    "getex",
    "msetnx count",
];

const REFUSED_BY_GETEX: [(&str, &[u8]); 36] = [
    ("FOO", SYNTAX),
    ("5", SYNTAX),
    ("KEEPTTL", SYNTAX),
    ("NX", SYNTAX),
    ("EX", SYNTAX),
    ("PX", SYNTAX),
    ("EXAT", SYNTAX),
    ("PXAT", SYNTAX),
    ("PERSIST EX", SYNTAX),
    ("PERSIST 5", SYNTAX),
    ("EX 10 PERSIST", SYNTAX),
    ("PERSIST EX 10", SYNTAX),
    ("PERSIST PXAT 10", SYNTAX),
    ("EX 10 PX 10", SYNTAX),
    ("PX 10 EXAT 10", SYNTAX),
    ("EXAT 10 PXAT 10", SYNTAX),
    ("EX 10 FOO", SYNTAX),
    ("EX x FOO", SYNTAX),
    ("EX x PERSIST", SYNTAX),
    ("EX 0 PERSIST", SYNTAX),
    ("EX 0 PX 5", SYNTAX),
    ("EX x", NOT_A_NUMBER),
    ("EX 1.5", NOT_A_NUMBER),
    ("EX ", NOT_A_NUMBER),
    ("PX x", NOT_A_NUMBER),
    ("EXAT 9223372036854775808", NOT_A_NUMBER),
    ("PXAT x", NOT_A_NUMBER),
    ("EX 0", GETEX_TIME),
    ("EX -1", GETEX_TIME),
    ("PX 0", GETEX_TIME),
    ("PX -5", GETEX_TIME),
    ("EXAT 0", GETEX_TIME),
    ("PXAT -1", GETEX_TIME),
    ("EX 9223372036854775807", GETEX_TIME),
    ("PX 9223372036854775807", GETEX_TIME),
    ("EXAT 9223372036854775807", GETEX_TIME),
];

const REFUSED: [(&str, &[u8]); 16] = [
    ("PSETEX KEY 0 other", PSETEX_TIME),
    ("PSETEX KEY -1 other", PSETEX_TIME),
    ("PSETEX KEY 9223372036854775807 other", PSETEX_TIME),
    ("PSETEX KEY 9223372036854775808 other", NOT_A_NUMBER),
    ("PSETEX KEY 1.5 other", NOT_A_NUMBER),
    ("PSETEX KEY x other", NOT_A_NUMBER),
    ("GETRANGE KEY x 1", NOT_A_NUMBER),
    ("GETRANGE KEY 1 x", NOT_A_NUMBER),
    ("GETRANGE KEY 0 1.5", NOT_A_NUMBER),
    ("GETRANGE KEY 9223372036854775808 1", NOT_A_NUMBER),
    ("SETRANGE KEY x other", NOT_A_NUMBER),
    ("SETRANGE KEY 9223372036854775808 other", NOT_A_NUMBER),
    ("SETRANGE KEY -1 other", OFFSET),
    ("SETRANGE KEY -1 ", OFFSET),
    ("SETRANGE KEY -9223372036854775808 other", OFFSET),
    ("INCRBYFLOAT KEY x", NO_FLOAT),
];

fn count_error(command: &str) -> Vec<u8> {
    let name = command.split(' ').next().unwrap().to_lowercase();
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn exec(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    run(connection, "MULTI", OK);
    for (command, _) in steps {
        run(connection, command, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

fn check_refused(connection: &mut Connection, name: &str, line: &str, error: &[u8]) {
    println!("{line}");
    let missing = format!("{name}-missing");
    run(connection, &line.replace("KEY", &missing), error);
    run(connection, &format!("EXISTS {missing}"), ZERO);
    run(connection, &format!("SET {name} value EX 5000"), OK);
    run(connection, &line.replace("KEY", name), error);
    run(connection, &format!("GET {name}"), VALUE);
    expect_seconds_left(connection, name, 5000);
}

fn check_watch(name: &str, start: &str, steps: &[(&str, &[u8])], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (line, reply) in steps {
            println!("{line} after {start}");
            for by_other in [true, false] {
                other.send(&request(&[b"DEL", name.as_bytes()]));
                other.receive_exactly(ZERO.len());
                if !start.is_empty() {
                    run(other, &start.replace("KEY", name), OK);
                }
                run(watcher, &format!("WATCH {name}"), OK);
                let client = if by_other { &mut *other } else { &mut *watcher };
                run(client, &line.replace("KEY", name), reply);
                run(watcher, "MULTI", OK);
                run(watcher, "PING", QUEUED);
                run(watcher, "EXEC", result);
            }
        }
    });
}

fn check_changed(name: &str, start: &str, steps: &[(&str, &[u8])]) {
    check_watch(name, start, steps, b"*-1\r\n");
}

fn check_unchanged(name: &str, start: &str, steps: &[(&str, &[u8])]) {
    check_watch(name, start, steps, b"*1\r\n+PONG\r\n");
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "SET count value EX 5000", OK);
        for command in WRONG_COUNTS {
            run(connection, command, &count_error(command));
        }
        run(connection, "GET count", VALUE);
        expect_seconds_left(connection, "count", 5000);
    });
}

#[test]
fn wrong_numbers_of_arguments_inside_a_transaction() {
    on_connection(|connection| {
        for command in WRONG_COUNTS {
            run(connection, "MULTI", OK);
            run(connection, "APPEND aborted value", QUEUED);
            run(connection, command, &count_error(command));
            run(connection, "EXEC", ABORTED);
        }
        run(connection, "EXISTS aborted", ZERO);
    });
}

#[test]
fn msetnx_with_a_missing_value() {
    let error = count_error("MSETNX");
    on_connection(|connection| {
        run(connection, "MSETNX odd value odd-2", &error);
        exec(
            connection,
            &[
                ("MSETNX odd value odd-2", &error),
                ("MSETNX odd-3 value", ONE),
            ],
        );
        run(connection, "EXISTS odd odd-2 odd-3", ONE);
    });
}

#[test]
fn getex_with_bad_options_and_times() {
    on_connection(|connection| {
        for (options, error) in REFUSED_BY_GETEX {
            let line = format!("GETEX KEY {options}");
            check_refused(connection, "bad-getex", &line, error);
        }
    });
}

#[test]
fn bad_numbers_and_times() {
    on_connection(|connection| {
        for (line, error) in REFUSED {
            check_refused(connection, "bad", line, error);
        }
    });
}

#[test]
fn other_types() {
    on_connection(|connection| {
        for (kind, create) in [
            ("hash", "HSET other-hash field value"),
            ("list", "RPUSH other-list value"),
            ("set", "SADD other-set value"),
            ("zset", "ZADD other-zset 1 value"),
        ] {
            let key = format!("other-{kind}");
            run(connection, create, ONE);
            run(connection, &format!("EXPIRE {key} 5000"), ONE);
            for line in [
                "APPEND KEY a",
                "APPEND KEY ",
                "STRLEN KEY",
                "GETEX KEY",
                "GETEX KEY EX 10",
                "GETEX KEY PERSIST",
                "GETEX KEY PXAT 1",
                "GETSET KEY a",
                "INCRBYFLOAT KEY 1",
                "GETRANGE KEY 0 1",
                "SETRANGE KEY 0 a",
                "SETRANGE KEY 0 ",
            ] {
                println!("{line} on {kind}");
                run(connection, &line.replace("KEY", &key), WRONG_TYPE);
            }
            let kind = format!("+{kind}\r\n");
            run(connection, &format!("TYPE {key}"), kind.as_bytes());
            expect_seconds_left(connection, &key, 5000);
        }
    });
}

#[test]
fn which_error_comes_first() {
    on_connection(|connection| {
        run(connection, "RPUSH first a", ONE);
        for (line, error) in [
            ("GETEX first FOO", SYNTAX),
            ("GETEX first EX x", NOT_A_NUMBER),
            ("GETEX first EX 0", GETEX_TIME),
            ("PSETEX first x a", NOT_A_NUMBER),
            ("PSETEX first 0 a", PSETEX_TIME),
            ("GETRANGE first x 1", NOT_A_NUMBER),
            ("GETRANGE first 1 x", NOT_A_NUMBER),
            ("SETRANGE first x a", NOT_A_NUMBER),
            ("SETRANGE first -1 a", OFFSET),
            ("SETRANGE first 536870912 a", WRONG_TYPE),
            ("SETRANGE first 536870912 ", WRONG_TYPE),
            ("INCRBYFLOAT first x", WRONG_TYPE),
            ("INCRBYFLOAT first inf", WRONG_TYPE),
        ] {
            run(connection, line, error);
        }
        for line in ["STRLEN first first", "GETRANGE first x", "MSETNX first a b"] {
            run(connection, line, &count_error(line));
        }
        run(connection, "LINDEX first 0", b"$1\r\na\r\n");
        run(connection, "TTL first", NO_EXPIRY);
    });
}

#[test]
fn inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "RPUSH inside-list a", ONE);
        exec(
            connection,
            &[
                ("APPEND inside val", b":3\r\n"),
                ("SETRANGE inside 3 ue", b":5\r\n"),
                ("STRLEN inside", b":5\r\n"),
                ("GETRANGE inside 1 2", b"$2\r\nal\r\n"),
                ("SETRANGE inside -1 a", OFFSET),
                ("GETSET inside-2 5", MISSING),
                ("INCRBYFLOAT inside-2 0.5", b"$3\r\n5.5\r\n"),
                ("INCRBYFLOAT inside-2 x", NO_FLOAT),
                ("INCRBYFLOAT inside-list 1", WRONG_TYPE),
                ("MSETNX inside-3 a inside a", ZERO),
                ("EXISTS inside-3", ZERO),
                ("MSETNX inside-3 a inside-4 b", ONE),
                ("PSETEX inside-3 0 value", PSETEX_TIME),
                ("PSETEX inside-3 5000000 value", OK),
                ("GETEX inside-3 PERSIST EX 5", SYNTAX),
                ("GETEX inside-3 PERSIST", VALUE),
                ("TTL inside-3", NO_EXPIRY),
                ("GETEX inside EX 5000", VALUE),
            ],
        );
        run(connection, "GET inside", VALUE);
        expect_seconds_left(connection, "inside", 5000);
        run(connection, "GET inside-2", b"$3\r\n5.5\r\n");
        run(connection, "GET inside-3", VALUE);
    });
}

#[test]
fn discarded_commands_change_nothing() {
    on_connection(|connection| {
        run(connection, "SET discarded value EX 5000", OK);
        run(connection, "MULTI", OK);
        for line in [
            "APPEND discarded a",
            "SETRANGE discarded 0 a",
            "GETSET discarded a",
            "GETEX discarded PERSIST",
            "PSETEX discarded 1 a",
            "MSETNX discarded-2 a",
            "INCRBYFLOAT discarded-3 1",
        ] {
            run(connection, line, QUEUED);
        }
        run(connection, "DISCARD", OK);
        run(connection, "GET discarded", VALUE);
        expect_seconds_left(connection, "discarded", 5000);
        run(connection, "EXISTS discarded-2 discarded-3", ZERO);
    });
}

#[test]
fn queued_commands_wait_for_exec() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "SET waits value", OK);
        run(first, "MULTI", OK);
        run(first, "APPEND waits a", QUEUED);
        run(first, "MSETNX waits-2 a", QUEUED);
        run(second, "GET waits", VALUE);
        run(second, "EXISTS waits-2", ZERO);
        run(first, "EXEC", b"*2\r\n:6\r\n:1\r\n");
        run(second, "GET waits", b"$6\r\nvaluea\r\n");
        run(second, "EXISTS waits-2", ONE);
    });
}

#[test]
fn watch_sees_changes_of_a_present_key() {
    for start in ["SET KEY 5", "SET KEY 5 EX 5000"] {
        check_changed(
            "watched",
            start,
            &[
                ("APPEND KEY a", b":2\r\n"),
                ("APPEND KEY ", ONE),
                ("SETRANGE KEY 0 5", ONE),
                ("GETEX KEY EX 5000", FIVE),
                ("GETEX KEY PXAT 1", FIVE),
                ("GETSET KEY 5", FIVE),
                ("PSETEX KEY 5000000 5", OK),
                ("INCRBYFLOAT KEY 0", FIVE),
            ],
        );
    }
    check_changed(
        "watched",
        "SET KEY 5 EX 5000",
        &[("GETEX KEY PERSIST", FIVE)],
    );
}

#[test]
fn watch_sees_changes_of_a_missing_key() {
    check_changed(
        "watched-missing",
        "",
        &[
            ("APPEND KEY a", ONE),
            ("APPEND KEY ", ZERO),
            ("SETRANGE KEY 0 5", ONE),
            ("GETSET KEY 5", MISSING),
            ("PSETEX KEY 5000000 5", OK),
            ("MSETNX KEY 5", ONE),
            ("INCRBYFLOAT KEY 0", b"$1\r\n0\r\n"),
        ],
    );
}

#[test]
fn watch_ignores_commands_that_change_nothing() {
    check_unchanged(
        "unchanged",
        "SET KEY 5",
        &[
            ("STRLEN KEY", ONE),
            ("GETRANGE KEY 0 1", FIVE),
            ("SETRANGE KEY 0 ", ONE),
            ("SETRANGE KEY -1 a", OFFSET),
            ("GETEX KEY", FIVE),
            ("GETEX KEY PERSIST", FIVE),
            ("GETEX KEY EX 0", GETEX_TIME),
            ("PSETEX KEY 0 5", PSETEX_TIME),
            ("MSETNX KEY 5", ZERO),
            ("MSETNX unchanged-2 5 KEY 5", ZERO),
            ("INCRBYFLOAT KEY x", NO_FLOAT),
        ],
    );
    check_unchanged(
        "unchanged-missing",
        "",
        &[
            ("SETRANGE KEY 0 ", ZERO),
            ("GETEX KEY", MISSING),
            ("GETEX KEY EX 5000", MISSING),
            ("GETEX KEY PXAT 1", MISSING),
            ("GETEX KEY PERSIST", MISSING),
            ("INCRBYFLOAT KEY x", NO_FLOAT),
        ],
    );
}

#[test]
fn a_refused_command_does_not_stop_the_next() {
    check(&[
        ("SETRANGE next -1 a", OFFSET),
        ("GETEX next FOO", SYNTAX),
        ("PSETEX next x a", NOT_A_NUMBER),
        ("APPEND next value", b":5\r\n"),
        ("GETEX next", VALUE),
    ]);
}
