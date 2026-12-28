use support::{
    MISSING, OK, bulk, check, exchange, expect_list, get, on_connection, on_connections, request,
    run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'delex' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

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

#[test]
fn equal_values() {
    check(&[
        ("SET equal value", OK),
        ("DELEX equal IFEQ other", ZERO),
        ("DELEX equal IFEQ VALUE", ZERO),
        ("DELEX equal IFEQ valu", ZERO),
        ("DELEX equal IFEQ ", ZERO),
        ("GET equal", VALUE),
        ("DELEX equal IFEQ value", ONE),
        ("GET equal", MISSING),
        ("DELEX equal IFEQ value", ZERO),
    ]);
}

#[test]
fn different_values() {
    check(&[
        ("SET different value", OK),
        ("DELEX different IFNE value", ZERO),
        ("GET different", VALUE),
        ("DELEX different IFNE other", ONE),
        ("EXISTS different", ZERO),
        ("DELEX different IFNE other", ZERO),
    ]);
}

#[test]
fn small_letters() {
    check(&[
        ("SET small value", OK),
        ("delex small ifne value", ZERO),
        ("delex small IfEq value", ONE),
        ("EXISTS small", ZERO),
    ]);
}

#[test]
fn numbers_are_compared_as_bytes() {
    check(&[
        ("SET number 12", OK),
        ("DELEX number IFEQ 012", ZERO),
        ("DELEX number IFNE 12", ZERO),
        ("INCR number", b":13\r\n"),
        ("DELEX number IFEQ 13", ONE),
    ]);
}

#[test]
fn empty_values() {
    check(&[
        ("SET empty ", OK),
        ("DELEX empty IFNE ", ZERO),
        ("DELEX empty IFEQ ", ONE),
        ("EXISTS empty", ZERO),
    ]);
}

#[test]
fn bytes_that_are_not_text() {
    let key = b"bytes\xff";
    on_connection(|connection| {
        set(connection, key, b"\x00\xff\r\n");
        let short = request(&[b"DELEX", key, b"IFEQ", b"\x00\xff"]);
        exchange(connection, &short, ZERO);
        get(connection, key, &bulk(b"\x00\xff\r\n"));
        let equal = request(&[b"DELEX", key, b"IFEQ", b"\x00\xff\r\n"]);
        exchange(connection, &equal, ONE);
        get(connection, key, MISSING);
    });
}

#[test]
fn keys_with_a_time() {
    check(&[
        ("SET time value EX 5000", OK),
        ("DELEX time IFEQ value", ONE),
        ("SET time value KEEPTTL", OK),
        ("TTL time", b":-1\r\n"),
    ]);
}

#[test]
fn wrong_types_and_errors() {
    on_connection(|connection| {
        run(connection, "RPUSH list value", ONE);
        run(connection, "SET error value", OK);
        run(connection, "DELEX list IFEQ value", WRONG_TYPE);
        run(connection, "DELEX list IFNE value", WRONG_TYPE);
        for key in ["list", "error", "error-missing"] {
            run(connection, &format!("DELEX {key} OTHER value"), SYNTAX);
            run(connection, &format!("DELEX {key} NX value"), SYNTAX);
        }
        for line in [
            "DELEX",
            "DELEX error",
            "DELEX error IFEQ",
            "DELEX error IFEQ value more",
            "DELEX error OTHER value more",
        ] {
            run(connection, line, ARGUMENTS);
        }
        run(connection, "GET error", VALUE);
        expect_list(connection, b"list", &[b"value"]);
    });
}

#[test]
fn in_a_transaction() {
    let replies = [b"*6\r\n", OK, ZERO, ONE, ZERO, SYNTAX, ZERO].concat();
    check(&[
        ("MULTI", OK),
        ("SET multi value", QUEUED),
        ("DELEX multi IFEQ other", QUEUED),
        ("DELEX multi IFEQ value", QUEUED),
        ("DELEX multi IFNE other", QUEUED),
        ("DELEX multi OTHER value", QUEUED),
        ("EXISTS multi", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check(&[("SET watched value", OK), ("RPUSH watched-list value", ONE)]);
    check_watched(&[
        ("watched", "DELEX watched IFEQ other", ZERO, false),
        ("watched", "DELEX watched IFNE value", ZERO, false),
        ("watched", "DELEX watched IFEQ value", ONE, true),
        ("watched", "DELEX watched IFEQ value", ZERO, false),
        (
            "watched-list",
            "DELEX watched-list IFEQ value",
            WRONG_TYPE,
            false,
        ),
    ]);
}
