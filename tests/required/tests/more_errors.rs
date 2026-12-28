use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::scope;
use support::{
    Connection, MISSING, OK, check, exchange, expect_seconds_left, on_connection, request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const PEXPIRE_TIME: &[u8] = b"-ERR invalid expire time in 'pexpire' command\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const KEYS: usize = 8;
const WRITES: usize = 1000;
const WRITERS: usize = 2;
const READERS: usize = 2;
const DIGITS: usize = 6;

const WRONG_COUNTS: [&str; 23] = [
    "MSET",
    "MSET count",
    "SETNX",
    "SETNX count",
    "SETNX count a b",
    "GETDEL",
    "GETDEL count count",
    "PEXPIRE",
    "PEXPIRE count",
    "PTTL",
    "PTTL count count",
    "PERSIST",
    "PERSIST count count",
    "TYPE",
    "TYPE count count",
    "UNLINK",
    "mset",
    "setnx count",
    "getdel",
    "pexpire count",
    "pttl",
    "persist",
    "SET KEEPTTL",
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

fn read_together(connection: &mut Connection, mget: &[u8]) -> Vec<Vec<u8>> {
    let requests = [&request(&[b"MULTI"]), mget, &request(&[b"EXEC"])].concat();
    let start = [OK, QUEUED, format!("*1\r\n*{KEYS}\r\n").as_bytes()].concat();
    exchange(connection, &requests, &start);
    (0..KEYS)
        .map(|_| {
            connection.expect_reply(format!("${DIGITS}\r\n").as_bytes());
            let value = connection.receive_exactly(DIGITS);
            connection.expect_reply(b"\r\n");
            value
        })
        .collect()
}

fn check_applied_as_a_whole(name: &str, msets: usize, in_exec: bool) {
    let keys: Vec<_> = (0..KEYS).map(|key| format!("{name}-{key}")).collect();
    let write = |connection: &mut Connection, value: usize| {
        let value = format!("{value:0DIGITS$}");
        let mut requests = Vec::new();
        let mut replies = Vec::new();
        if in_exec {
            requests.extend(request(&[b"MULTI"]));
            replies.extend([OK, &QUEUED.repeat(msets)].concat());
            replies.extend(format!("*{msets}\r\n").as_bytes());
        }
        for keys in keys.chunks(KEYS / msets) {
            let mut words: Vec<&[u8]> = vec![b"MSET"];
            words.extend(
                keys.iter()
                    .flat_map(|key| [key.as_bytes(), value.as_bytes()]),
            );
            requests.extend(request(&words));
            replies.extend(OK);
        }
        if in_exec {
            requests.extend(request(&[b"EXEC"]));
        }
        exchange(connection, &requests, &replies);
    };
    let mut words: Vec<&[u8]> = vec![b"MGET"];
    words.extend(keys.iter().map(String::as_bytes));
    let mget = request(&words);
    on_connection(|connection| write(connection, 0));
    let writing = AtomicUsize::new(WRITERS);
    scope(|scope| {
        for writer in 0..WRITERS {
            let (write, writing) = (&write, &writing);
            scope.spawn(move || {
                on_connection(|connection| {
                    for number in 0..WRITES {
                        write(connection, number * WRITERS + writer);
                    }
                    writing.fetch_sub(1, Ordering::Relaxed);
                });
            });
        }
        for _ in 0..READERS {
            scope.spawn(|| {
                on_connection(|connection| {
                    for _ in 0..WRITES {
                        let values = read_together(connection, &mget);
                        assert!(
                            values.iter().all(|value| *value == values[0]),
                            "only a part of the values was set: {}",
                            values.concat().escape_ascii()
                        );
                        if writing.load(Ordering::Relaxed) == 0 {
                            break;
                        }
                    }
                });
            });
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "SETEX count 5000 value", OK);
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
            run(connection, "MSET aborted value", QUEUED);
            run(connection, command, &count_error(command));
            run(connection, "EXEC", ABORTED);
        }
        run(connection, "EXISTS aborted", ZERO);
    });
}

#[test]
fn mset_with_a_missing_value() {
    let error = count_error("MSET");
    on_connection(|connection| {
        run(connection, "MSET odd value odd-2", &error);
        exec(
            connection,
            &[
                ("SET odd value", OK),
                ("MSET odd other odd-2", &error),
                ("SETNX odd-3 value", ONE),
            ],
        );
        run(connection, "GET odd", VALUE);
        run(connection, "EXISTS odd-2 odd-3", ONE);
    });
}

#[test]
fn arguments_are_counted_before_the_type_is_checked() {
    check(&[
        ("RPUSH count-list a", ONE),
        (
            "GETDEL count-list count-list",
            b"-ERR wrong number of arguments for 'getdel' command\r\n",
        ),
        (
            "MSET count-list a count-list",
            b"-ERR wrong number of arguments for 'mset' command\r\n",
        ),
        ("LINDEX count-list 0", b"$1\r\na\r\n"),
    ]);
}

#[test]
fn pexpire_checks_options_then_the_time_then_the_key() {
    check(&[
        ("SET order value", OK),
        (
            "PEXPIRE order x extra",
            b"-ERR Unsupported option extra\r\n",
        ),
        (
            "PEXPIRE order 0 extra",
            b"-ERR Unsupported option extra\r\n",
        ),
        ("PEXPIRE order 5 6 7", b"-ERR Unsupported option 6\r\n"),
        (
            "PEXPIRE no-order 5 extra",
            b"-ERR Unsupported option extra\r\n",
        ),
        ("PEXPIRE no-order x", NOT_A_NUMBER),
        ("PEXPIRE no-order 9223372036854775807", PEXPIRE_TIME),
        ("PEXPIRE no-order 5", ZERO),
        ("GET order", VALUE),
        ("PTTL order", b":-1\r\n"),
    ]);
}

#[test]
fn strings_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "RPUSH inside-list a", ONE);
        exec(
            connection,
            &[
                ("MSET inside-1 value inside-2 2", OK),
                ("SETNX inside-1 other", ZERO),
                ("SETNX inside-3 other", ONE),
                ("GETDEL inside-1", VALUE),
                ("GETDEL inside-1", MISSING),
                ("GETDEL inside-list", WRONG_TYPE),
                ("SET inside-2 value GET", b"$1\r\n2\r\n"),
                ("SET inside-4 value GET", MISSING),
                ("SET inside-list value GET", WRONG_TYPE),
                ("SET inside-2 value KEEPTTL EX 10", SYNTAX),
                ("SET inside-3 value KEEPTTL", OK),
            ],
        );
        run(connection, "EXISTS inside-1", ZERO);
        run(connection, "GET inside-2", VALUE);
        run(connection, "GET inside-3", VALUE);
        run(connection, "LINDEX inside-list 0", b"$1\r\na\r\n");
    });
}

#[test]
fn keys_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "SET inside-key value", OK);
        exec(
            connection,
            &[
                ("PTTL inside-key", b":-1\r\n"),
                ("PERSIST inside-key", ZERO),
                ("PEXPIRE inside-key x", NOT_A_NUMBER),
                ("PEXPIRE inside-key 9223372036854775807", PEXPIRE_TIME),
                ("PEXPIRE inside-key 8000000", ONE),
                ("PERSIST inside-key", ONE),
                ("TYPE inside-key", b"+string\r\n"),
                ("UNLINK inside-key inside-key", ONE),
                ("TYPE inside-key", b"+none\r\n"),
                ("PTTL inside-key", b":-2\r\n"),
                ("SET inside-key value", OK),
                ("PEXPIRE inside-key 5000000", ONE),
                ("SET inside-key value KEEPTTL", OK),
            ],
        );
        expect_seconds_left(connection, "inside-key", 5000);
    });
}

#[test]
fn queued_commands_wait_for_exec() {
    on_connection(|other| {
        on_connection(|connection| {
            run(connection, "SET waits value", OK);
            run(connection, "MULTI", OK);
            run(connection, "MSET waits other waits-2 other", QUEUED);
            run(connection, "UNLINK waits", QUEUED);
            run(other, "GET waits", VALUE);
            run(other, "EXISTS waits-2", ZERO);
            run(connection, "EXEC", b"*2\r\n+OK\r\n:1\r\n");
            run(other, "EXISTS waits waits-2", ONE);
        });
    });
}

#[test]
fn discarded_commands_change_nothing() {
    check(&[
        ("SET discarded value", OK),
        ("MULTI", OK),
        ("MSET discarded other discarded-2 other", QUEUED),
        ("SETNX discarded-3 other", QUEUED),
        ("GETDEL discarded", QUEUED),
        ("PEXPIRE discarded 0", QUEUED),
        ("UNLINK discarded", QUEUED),
        ("DISCARD", OK),
        ("GET discarded", VALUE),
        ("EXISTS discarded-2 discarded-3", ZERO),
    ]);
}

#[test]
fn mset_is_applied_as_a_whole() {
    check_applied_as_a_whole("outside", 1, false);
}

#[test]
fn mset_in_exec_is_applied_as_a_whole() {
    check_applied_as_a_whole("in-exec", 1, true);
}

#[test]
fn two_msets_in_exec_are_applied_as_a_whole() {
    check_applied_as_a_whole("two-in-exec", 2, true);
}
