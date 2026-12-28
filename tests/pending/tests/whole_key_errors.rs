use support::{Connection, OK, check, on_connection, on_connections, request, run};

type Step<'a> = (&'a str, &'a [u8]);

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const EXPIREAT_TIME: &[u8] = b"-ERR invalid expire time in 'expireat' command\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";
const SAME: &[u8] = b"-ERR source and destination objects are the same\r\n";
const EXTRA: &[u8] = b"-ERR Unsupported option extra\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";

const WRONG_COUNTS: [&str; 32] = [
    "EXPIREAT",
    "EXPIREAT count",
    "PEXPIREAT",
    "PEXPIREAT count",
    "EXPIRETIME",
    "EXPIRETIME count count",
    "PEXPIRETIME",
    "PEXPIRETIME count count",
    "RENAME",
    "RENAME count",
    "RENAME count count-2 count-3",
    "RENAMENX",
    "RENAMENX count",
    "RENAMENX count count-2 count-3",
    "COPY",
    "COPY count",
    "TOUCH",
    "RANDOMKEY count",
    "DBSIZE count",
    "KEYS",
    "KEYS count count",
    "expireat count",
    "pexpireat",
    "expiretime",
    "pexpiretime",
    "rename count",
    "renamenx",
    "copy count",
    "touch",
    "randomkey count",
    "dbsize count",
    "Keys",
];

fn count_error(command: &str) -> Vec<u8> {
    let name = command.split(' ').next().unwrap().to_lowercase();
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn exec(connection: &mut Connection, steps: &[Step]) {
    run(connection, "MULTI", OK);
    for (line, _) in steps {
        run(connection, line, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

fn check_watched(name: &str, start: &[Step], cases: &[(&str, &[u8], bool, bool)]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        let (source, target) = (format!("{name}-source"), format!("{name}-target"));
        let on_keys = |line: &str| line.replace("SOURCE", &source).replace("TARGET", &target);
        for (line, reply, source_changes, target_changes) in cases {
            for (key, changes) in [(&source, source_changes), (&target, target_changes)] {
                for by_other in [true, false] {
                    println!("{line} {key}");
                    other.send(&request(&[b"DEL", source.as_bytes(), target.as_bytes()]));
                    other.receive_exactly(ZERO.len());
                    for (line, reply) in start {
                        run(watcher, &on_keys(line), reply);
                    }
                    run(watcher, &format!("WATCH {key}"), OK);
                    let client = if by_other { &mut *other } else { &mut *watcher };
                    run(client, &on_keys(line), reply);
                    run(watcher, "MULTI", OK);
                    run(watcher, "PING", QUEUED);
                    run(watcher, "EXEC", if *changes { REFUSED } else { DONE });
                }
            }
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "SET count value", OK);
        for command in WRONG_COUNTS {
            run(connection, command, &count_error(command));
        }
        run(connection, "GET count", VALUE);
        run(connection, "TTL count", b":-1\r\n");
        run(connection, "EXISTS count-2 count-3", ZERO);
    });
}

#[test]
fn wrong_numbers_of_arguments_inside_a_transaction() {
    on_connection(|connection| {
        for command in WRONG_COUNTS {
            run(connection, "MULTI", OK);
            run(connection, "SET aborted value", QUEUED);
            run(connection, command, &count_error(command));
            run(connection, "EXEC", ABORTED);
        }
        run(connection, "EXISTS aborted", ZERO);
    });
}

#[test]
fn bad_numbers() {
    on_connection(|connection| {
        run(connection, "SET numbers value", OK);
        for number in [
            "abc",
            "",
            "1.5",
            "1e3",
            "0x10",
            "+10",
            "010",
            "-0",
            "10s",
            "10\n",
            "\t10",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            for command in ["EXPIREAT", "PEXPIREAT"] {
                for key in ["numbers", "no-numbers"] {
                    run(
                        connection,
                        &format!("{command} {key} {number}"),
                        NOT_A_NUMBER,
                    );
                }
            }
        }
        for number in [
            "9223372036854775807",
            "9223372036854776",
            "-9223372036854776",
            "-9223372036854775808",
        ] {
            for key in ["numbers", "no-numbers"] {
                run(
                    connection,
                    &format!("EXPIREAT {key} {number}"),
                    EXPIREAT_TIME,
                );
            }
        }
        run(connection, "GET numbers", VALUE);
        run(connection, "PEXPIRETIME numbers", b":-1\r\n");
    });
}

#[test]
fn unknown_options() {
    check(&[
        ("SET options value", OK),
        ("EXPIREAT options 5000000000 extra", EXTRA),
        ("PEXPIREAT options 5000000000000 extra", EXTRA),
        ("EXPIREAT options 5 6 7", b"-ERR Unsupported option 6\r\n"),
        ("COPY options options-2 extra", SYNTAX),
        ("COPY options options-2 REPLACE extra", SYNTAX),
        ("COPY options options-2 extra REPLACE", SYNTAX),
        ("FLUSHALL extra", SYNTAX),
        ("FLUSHDB extra", SYNTAX),
        ("FLUSHALL ASYNC SYNC", SYNTAX),
        ("FLUSHDB SYNC extra", SYNTAX),
        ("FLUSHALL ASYNC ASYNC", SYNTAX),
        ("FLUSHDB 0", SYNTAX),
        ("GET options", VALUE),
        ("EXPIRETIME options", b":-1\r\n"),
        ("EXISTS options-2", ZERO),
    ]);
}

#[test]
fn which_error_comes_first() {
    check(&[
        ("SET order value", OK),
        ("EXPIREAT order abc extra", EXTRA),
        ("PEXPIREAT no-order abc extra", EXTRA),
        ("EXPIREAT no-order 9223372036854775807 extra", EXTRA),
        ("EXPIREAT no-order abc", NOT_A_NUMBER),
        ("EXPIREAT no-order 9223372036854775807", EXPIREAT_TIME),
        ("COPY order order extra", SYNTAX),
        ("COPY no-order no-order-2 extra", SYNTAX),
        ("COPY no-order no-order", SAME),
        ("COPY no-order order", ZERO),
        ("RENAMENX no-order order", NO_KEY),
        ("RENAMENX no-order no-order", NO_KEY),
        ("GET order", VALUE),
    ]);
}

#[test]
fn commands_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "SET inside value", OK);
        exec(
            connection,
            &[
                ("RENAME inside inside-2", OK),
                ("RENAME inside inside-2", NO_KEY),
                ("RENAMENX inside-2 inside", ONE),
                ("COPY inside inside-2", ONE),
                ("COPY inside inside-2", ZERO),
                ("COPY inside inside-2 REPLACE", ONE),
                ("COPY inside inside", SAME),
                ("COPY inside inside-3 extra", SYNTAX),
                ("RENAMENX inside inside-2", ZERO),
                ("EXPIREAT inside 5000000000", ONE),
                ("EXPIRETIME inside", b":5000000000\r\n"),
                ("PEXPIREAT inside-2 5000000000001", ONE),
                ("PEXPIRETIME inside-2", b":5000000000001\r\n"),
                ("EXPIREAT inside abc", NOT_A_NUMBER),
                ("TOUCH inside inside-2 inside-3 inside", b":3\r\n"),
                ("KEYS inside-[23]", b"*1\r\n$8\r\ninside-2\r\n"),
                ("PEXPIREAT inside-2 0", ONE),
                ("KEYS inside-*", b"*0\r\n"),
                ("FLUSHALL extra", SYNTAX),
                ("GET inside", VALUE),
            ],
        );
        run(connection, "EXPIRETIME inside", b":5000000000\r\n");
        run(connection, "EXISTS inside-2 inside-3", ZERO);
    });
}

#[test]
fn discarded_commands_change_nothing() {
    check(&[
        ("SET discarded value", OK),
        ("MULTI", OK),
        ("RENAME discarded discarded-2", QUEUED),
        ("COPY discarded discarded-3", QUEUED),
        ("EXPIREAT discarded 1", QUEUED),
        ("DISCARD", OK),
        ("GET discarded", VALUE),
        ("EXPIRETIME discarded", b":-1\r\n"),
        ("EXISTS discarded-2 discarded-3", ZERO),
    ]);
}

#[test]
fn watched_keys_with_a_missing_target() {
    check_watched(
        "watch-missing",
        &[("SET SOURCE value", OK)],
        &[
            ("RENAME SOURCE TARGET", OK, true, true),
            ("RENAMENX SOURCE TARGET", ONE, true, true),
            ("COPY SOURCE TARGET", ONE, false, true),
            ("COPY SOURCE TARGET REPLACE", ONE, false, true),
            ("RENAME SOURCE SOURCE", OK, false, false),
            ("RENAMENX SOURCE SOURCE", ZERO, false, false),
            ("RENAME TARGET SOURCE", NO_KEY, false, false),
            ("RENAMENX TARGET SOURCE", NO_KEY, false, false),
            ("COPY TARGET SOURCE", ZERO, false, false),
            ("COPY TARGET SOURCE REPLACE", ZERO, false, false),
            ("COPY SOURCE SOURCE", SAME, false, false),
        ],
    );
}

#[test]
fn watched_keys_with_a_present_target() {
    check_watched(
        "watch-present",
        &[("SET SOURCE value", OK), ("RPUSH TARGET a", ONE)],
        &[
            ("RENAME SOURCE TARGET", OK, true, true),
            ("RENAMENX SOURCE TARGET", ZERO, false, false),
            ("COPY SOURCE TARGET", ZERO, false, false),
            ("COPY SOURCE TARGET REPLACE", ONE, false, true),
            ("COPY SOURCE TARGET extra", SYNTAX, false, false),
        ],
    );
}

#[test]
fn watched_keys_and_expiry_times() {
    check_watched(
        "watch-times",
        &[("SET SOURCE value", OK)],
        &[
            ("EXPIREAT SOURCE 5000000000", ONE, true, false),
            ("PEXPIREAT SOURCE 5000000000000", ONE, true, false),
            ("EXPIREAT SOURCE 1", ONE, true, false),
            ("PEXPIREAT SOURCE 0", ONE, true, false),
            ("EXPIREAT TARGET 5000000000", ZERO, false, false),
            ("EXPIREAT TARGET 1", ZERO, false, false),
            ("EXPIREAT SOURCE abc", NOT_A_NUMBER, false, false),
            ("EXPIRETIME SOURCE", b":-1\r\n", false, false),
            ("PEXPIRETIME SOURCE", b":-1\r\n", false, false),
            ("TOUCH SOURCE TARGET", ONE, false, false),
            ("KEYS watch-times-target", b"*0\r\n", false, false),
        ],
    );
}
