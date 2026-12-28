use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::{
    Connection, OK, array, bulk, check, exchange, expect_list, expect_seconds_left, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const VALUE_IS_NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const VALUE_IS_NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NO_NUMBER: &[u8] = b"-ERR Increment is not an integer or out of range\r\n";
const NO_FLOAT: &[u8] = b"-ERR Increment is not a valid float\r\n";
const INFINITE: &[u8] = b"-ERR BYFLOAT increment cannot be Infinity\r\n";
const LOWER_IS_NO_NUMBER: &[u8] = b"-ERR LBOUND is not an integer or out of range\r\n";
const UPPER_IS_NO_NUMBER: &[u8] = b"-ERR UBOUND is not an integer or out of range\r\n";
const UPPER_IS_NO_FLOAT: &[u8] = b"-ERR UBOUND is not a valid float\r\n";
const BOUNDS: &[u8] = b"-ERR LBOUND can't be greater than UBOUND\r\n";
const NO_TIME: &[u8] = b"-ERR ENX flag requires an expiration\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'increx' command\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'increx' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_watched(steps: &[(&str, &str, &[u8], bool)]) {
    on_connections(2, |connections| {
        for (key, line, reply, changes) in steps {
            println!("{line}");
            run(&mut connections[0], &format!("WATCH {key}"), OK);
            run(&mut connections[1], line, reply);
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            let result = if *changes { NOT_RUN } else { RUN };
            run(&mut connections[0], "EXEC", result);
        }
    });
}

fn pair(value: i64, change: i64) -> Vec<u8> {
    format!("*2\r\n:{value}\r\n:{change}\r\n").into_bytes()
}

fn check_numbers(steps: &[(&str, i64, i64)]) {
    on_connection(|connection| {
        for (line, value, change) in steps {
            println!("{line}");
            run(connection, line, &pair(*value, *change));
        }
    });
}

#[test]
fn whole_numbers() {
    check_numbers(&[
        ("INCREX whole", 1, 1),
        ("INCREX whole", 2, 1),
        ("INCREX whole BYINT 5", 7, 5),
        ("increx whole byint -10", -3, -10),
        ("INCREX whole BYINT 0", -3, 0),
        ("INCREX whole-other BYINT 0", 0, 0),
    ]);
    check(&[
        ("GET whole", b"$2\r\n-3\r\n"),
        ("GET whole-other", b"$1\r\n0\r\n"),
    ]);
}

#[test]
fn floats() {
    on_connection(|connection| {
        for (line, value, change) in [
            ("INCREX float BYFLOAT 1.5", "1.5", "1.5"),
            ("INCREX float BYFLOAT 0.1", "1.6", "0.1"),
            ("increx float byfloat -0.6", "1", "-0.6"),
            ("INCREX float BYFLOAT 5e3", "5001", "5000"),
            ("INCREX float BYFLOAT 0", "5001", "0"),
        ] {
            println!("{line}");
            run(connection, line, &array(&[value, change]));
        }
        run(connection, "INCREX float", &pair(5002, 1));
        run(connection, "SET float 3.0", OK);
        run(connection, "INCREX float", VALUE_IS_NO_NUMBER);
        run(connection, "INCREX float BYFLOAT 0", &array(&["3", "0"]));
        run(connection, "GET float", b"$1\r\n3\r\n");
    });
}

#[test]
fn only_missing_or_existing_keys() {
    check_numbers(&[
        ("INCREX there XX", 0, 0),
        ("INCREX there NX", 1, 1),
        ("INCREX there nx", 1, 0),
        ("INCREX there NX BYINT 7 EX 5000", 1, 0),
        ("INCREX there xx", 2, 1),
        ("INCREX there-missing XX EX 5000", 0, 0),
    ]);
    check(&[
        ("INCREX there NX BYFLOAT 1.5", &array(&["2", "0"])),
        ("INCREX there-missing XX BYFLOAT 1", &array(&["0", "0"])),
        ("TTL there", NO_EXPIRY),
        ("EXISTS there-missing", ZERO),
    ]);
}

#[test]
fn times() {
    let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + Duration::from_secs(5000);
    on_connection(|connection| {
        for option in [
            "EX 5000".to_string(),
            "px 5000000".to_string(),
            format!("EXAT {}", end.as_secs()),
            format!("PXAT {}", end.as_millis()),
        ] {
            println!("{option}");
            run(connection, "SET time 1 EX 9000", OK);
            run(connection, &format!("INCREX time {option}"), &pair(2, 1));
            expect_seconds_left(connection, "time", 5000);
            run(connection, "INCREX time", &pair(3, 1));
            expect_seconds_left(connection, "time", 5000);
        }
        run(connection, "INCREX time PERSIST", &pair(4, 1));
        run(connection, "TTL time", NO_EXPIRY);
        run(connection, "INCREX time EXAT 1", &pair(5, 1));
        run(connection, "EXISTS time", ZERO);
        run(connection, "INCREX time PXAT 1", &pair(1, 1));
        run(connection, "EXISTS time", ZERO);
    });
}

#[test]
fn time_only_when_there_is_none() {
    on_connection(|connection| {
        run(connection, "INCREX enx ENX EX 5000", &pair(1, 1));
        expect_seconds_left(connection, "enx", 5000);
        run(connection, "INCREX enx EX 9000 enx", &pair(2, 1));
        expect_seconds_left(connection, "enx", 5000);
        run(connection, "INCREX enx ENX EXAT 1", &pair(3, 1));
        expect_seconds_left(connection, "enx", 5000);
        run(connection, "INCREX enx PERSIST", &pair(4, 1));
        run(connection, "INCREX enx ENX PX 5000000", &pair(5, 1));
        expect_seconds_left(connection, "enx", 5000);
    });
}

#[test]
fn bounds() {
    check(&[("SET bound 10", OK), ("SET bound-above 100", OK)]);
    check_numbers(&[
        ("INCREX bound UBOUND 10", 10, 0),
        ("INCREX bound UBOUND 11", 11, 1),
        ("INCREX bound BYINT 5 UBOUND 13", 11, 0),
        ("INCREX bound BYINT -12 LBOUND 0", 11, 0),
        ("increx bound byint -11 lbound 0 ubound 5", 0, -11),
        ("INCREX bound BYINT 5 LBOUND 10", 0, 0),
        ("INCREX bound-above UBOUND 50", 100, 0),
        ("INCREX bound-above BYINT -1 UBOUND 50", 100, 0),
        ("INCREX bound-missing BYINT 5 UBOUND 3 EX 5000", 0, 0),
    ]);
    check(&[
        ("GET bound", b"$1\r\n0\r\n"),
        ("EXISTS bound-missing", ZERO),
    ]);
}

#[test]
fn saturate() {
    check(&[("SET full 11", OK), ("SET full-above 100", OK)]);
    check_numbers(&[
        ("INCREX full SATURATE", 12, 1),
        ("INCREX full BYINT 5 UBOUND 13 SATURATE", 13, 1),
        ("INCREX full saturate UBOUND 13 BYINT 5", 13, 0),
        ("INCREX full BYINT -100 LBOUND 0 SATURATE", 0, -13),
        ("INCREX full BYINT 5 LBOUND 10 SATURATE", 10, 10),
        ("INCREX full LBOUND 5 UBOUND 5 SATURATE", 5, -5),
        ("INCREX full-above UBOUND 50 SATURATE", 50, -50),
        ("INCREX full-missing BYINT 5 UBOUND 3 SATURATE", 3, 3),
    ]);
    check(&[("GET full", b"$1\r\n5\r\n")]);
}

#[test]
fn bounds_of_floats() {
    on_connection(|connection| {
        run(connection, "SET real 1.5", OK);
        for (options, value, change) in [
            ("1 UBOUND 2.25", "1.5", "0"),
            ("1 UBOUND 2.25 SATURATE", "2.25", "0.75"),
            ("-1 LBOUND 2 SATURATE", "2", "-0.25"),
            ("-1 LBOUND 1.5", "2", "0"),
            ("1 UBOUND inf", "3", "1"),
        ] {
            println!("{options}");
            let line = format!("INCREX real BYFLOAT {options}");
            run(connection, &line, &array(&[value, change]));
        }
    });
}

#[test]
fn smallest_and_largest_numbers() {
    check(&[
        ("SET large 9223372036854775806", OK),
        ("SET low -9223372036854775807", OK),
    ]);
    check_numbers(&[
        ("INCREX large BYINT 2", i64::MAX - 1, 0),
        ("INCREX large BYINT 2 SATURATE", i64::MAX, 1),
        ("INCREX large", i64::MAX, 0),
        ("INCREX large BYINT -9223372036854775808", -1, i64::MIN),
        ("INCREX low BYINT -2", i64::MIN + 1, 0),
        ("INCREX low BYINT -2 SATURATE", i64::MIN, -1),
    ]);
}

#[test]
fn times_and_bounds() {
    on_connection(|connection| {
        run(connection, "SET both 5 EX 5000", OK);
        for option in ["EX 9000", "PERSIST", "EXAT 1"] {
            let line = format!("INCREX both BYINT 5 UBOUND 6 {option}");
            run(connection, &line, &pair(5, 0));
            expect_seconds_left(connection, "both", 5000);
        }
        let line = "INCREX both BYINT 5 UBOUND 6 SATURATE EX";
        run(connection, &format!("{line} 7000"), &pair(6, 1));
        expect_seconds_left(connection, "both", 7000);
        run(connection, &format!("{line} 9000"), &pair(6, 0));
        expect_seconds_left(connection, "both", 9000);
    });
}

#[test]
fn values_that_are_no_numbers() {
    on_connection(|connection| {
        for value in ["value", "", "007", "1x", "9223372036854775808"] {
            println!("{value}");
            run(connection, &format!("SET text {value}"), OK);
            run(connection, "INCREX text", VALUE_IS_NO_NUMBER);
            run(connection, "INCREX text NX", VALUE_IS_NO_NUMBER);
        }
        run(connection, "SET text value", OK);
        run(connection, "INCREX text BYFLOAT 1", VALUE_IS_NO_FLOAT);
        let key = b"bytes\xff";
        exchange(connection, &request(&[b"SET", key, b"1\x00"]), OK);
        exchange(connection, &request(&[b"INCREX", key]), VALUE_IS_NO_NUMBER);
        exchange(connection, &request(&[b"SET", key, b"1"]), OK);
        exchange(connection, &request(&[b"INCREX", key]), &pair(2, 1));
    });
}

#[test]
fn wrong_types() {
    on_connection(|connection| {
        run(connection, "RPUSH list 1", ONE);
        for (options, error) in [
            ("", WRONG_TYPE),
            (" NX", WRONG_TYPE),
            (" BYFLOAT 1", WRONG_TYPE),
            (" OTHER", SYNTAX),
            (" EX 0", TIME),
            (" BYINT x", NO_NUMBER),
            (" LBOUND 5 UBOUND 1", BOUNDS),
        ] {
            println!("{options}");
            run(connection, &format!("INCREX list{options}"), error);
        }
        expect_list(connection, b"list", &[b"1"]);
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        for (options, error) in [
            ("OTHER", SYNTAX),
            ("5", SYNTAX),
            ("KEEPTTL", SYNTAX),
            ("BYINT", SYNTAX),
            ("BYFLOAT", SYNTAX),
            ("UBOUND", SYNTAX),
            ("EX", SYNTAX),
            ("NX XX", SYNTAX),
            ("NX NX", SYNTAX),
            ("SATURATE SATURATE", SYNTAX),
            ("BYINT 1 BYINT 1", SYNTAX),
            ("BYINT 1 BYFLOAT 1", SYNTAX),
            ("UBOUND 1 UBOUND 1", SYNTAX),
            ("EX 10 EX 10", SYNTAX),
            ("EX 10 PX 10", SYNTAX),
            ("EX 10 PERSIST", SYNTAX),
            ("ENX PERSIST", SYNTAX),
            ("BYINT x OTHER", SYNTAX),
            ("EX 0 OTHER", SYNTAX),
            ("BYINT x", NO_NUMBER),
            ("BYINT 1.5", NO_NUMBER),
            ("BYINT 9223372036854775808", NO_NUMBER),
            ("EX x BYINT x", NO_NUMBER),
            ("EX 0 BYINT x", NO_NUMBER),
            ("BYFLOAT x", NO_FLOAT),
            ("BYFLOAT nan", NO_FLOAT),
            ("BYFLOAT inf", INFINITE),
            ("LBOUND 1.5", LOWER_IS_NO_NUMBER),
            ("BYINT 1 UBOUND x", UPPER_IS_NO_NUMBER),
            ("BYFLOAT 1 UBOUND x", UPPER_IS_NO_FLOAT),
            ("LBOUND 2 UBOUND 1", BOUNDS),
            ("BYFLOAT 1 LBOUND 2 UBOUND 1", BOUNDS),
            ("EX 0 LBOUND 2 UBOUND 1", BOUNDS),
            ("ENX", NO_TIME),
            ("EX x", VALUE_IS_NO_NUMBER),
            ("EX 0", TIME),
            ("PXAT -1", TIME),
            ("XX EX 0", TIME),
            ("EX 9223372036854775807", TIME),
        ] {
            println!("{options}");
            run(connection, &format!("INCREX error {options}"), error);
        }
        run(connection, "INCREX", ARGUMENTS);
        run(connection, "EXISTS error", ZERO);
    });
}

#[test]
fn in_a_transaction() {
    let replies = [
        b"*5\r\n",
        &pair(1, 1)[..],
        &pair(1, 0),
        SYNTAX,
        &pair(3, 2),
        b"$1\r\n3\r\n",
    ];
    check(&[
        ("MULTI", OK),
        ("INCREX multi", QUEUED),
        ("INCREX multi UBOUND 1", QUEUED),
        ("INCREX multi OTHER", QUEUED),
        ("INCREX multi BYINT 2", QUEUED),
        ("GET multi", QUEUED),
        ("EXEC", &replies.concat()),
    ]);
}

#[test]
fn what_watch_sees() {
    check_watched(&[
        ("watched", "INCREX watched XX", &pair(0, 0), false),
        ("watched", "INCREX watched", &pair(1, 1), true),
        ("watched", "INCREX watched NX", &pair(1, 0), false),
        ("watched", "INCREX watched UBOUND 1", &pair(1, 0), false),
        (
            "watched",
            "INCREX watched UBOUND 1 EX 5000",
            &pair(1, 0),
            false,
        ),
        ("watched", "INCREX watched BYINT 0", &pair(1, 0), true),
        (
            "watched",
            "INCREX watched UBOUND 1 SATURATE",
            &pair(1, 0),
            true,
        ),
        ("watched", "INCREX watched OTHER", SYNTAX, false),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "INCREX hello", &pair(1, 1));
        run(connection, "INCREX hello NX", &pair(1, 0));
        run(
            connection,
            "INCREX hello BYFLOAT 0.5",
            b"*2\r\n,1.5\r\n,0.5\r\n",
        );
        run(
            connection,
            "INCREX hello BYFLOAT 1 UBOUND 2",
            b"*2\r\n,1.5\r\n,0\r\n",
        );
        run(
            connection,
            "INCREX hello-missing XX BYFLOAT 1",
            b"*2\r\n,0\r\n,0\r\n",
        );
    });
}
