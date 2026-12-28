use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_list, expect_seconds_left, get,
    on_connection, on_connections, request, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const OTHER: &[u8] = b"$5\r\nother\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'set' command\r\n";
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

#[test]
fn equal_and_different_values() {
    check(&[
        ("SET plain value", OK),
        ("SET plain other IFEQ value", OK),
        ("GET plain", OTHER),
        ("SET plain third IFEQ value", MISSING),
        ("SET plain third IFEQ OTHER", MISSING),
        ("SET plain third IFEQ othe", MISSING),
        ("SET plain third IFEQ others", MISSING),
        ("GET plain", OTHER),
        ("set plain value ifeq other", OK),
        ("GET plain", VALUE),
    ]);
}

#[test]
fn missing_keys() {
    check(&[
        ("SET missing value IFEQ value", MISSING),
        ("SET missing value IFEQ ", MISSING),
        ("SET missing value IFEQ value GET", MISSING),
        ("SET missing value IFEQ value EX 5000", MISSING),
        ("EXISTS missing", ZERO),
    ]);
}

#[test]
fn with_get() {
    check(&[
        ("SET old value", OK),
        ("SET old other IFEQ value GET", VALUE),
        ("SET old value GET IFEQ wrong", OTHER),
        ("GET old", OTHER),
    ]);
}

#[test]
fn numbers_are_compared_as_bytes() {
    check(&[
        ("SET number 5", OK),
        ("SET number 6 IFEQ 05", MISSING),
        ("SET number 6 IFEQ 5.0", MISSING),
        ("SET number 6 IFEQ 5", OK),
        ("INCR number", b":7\r\n"),
        ("SET number 8 IFEQ 7", OK),
        ("GET number", b"$1\r\n8\r\n"),
    ]);
}

#[test]
fn empty_values() {
    check(&[
        ("SET empty ", OK),
        ("SET empty value IFEQ x", MISSING),
        ("SET empty value IFEQ ", OK),
        ("SET empty  IFEQ value", OK),
        ("GET empty", b"$0\r\n\r\n"),
    ]);
}

#[test]
fn bytes_that_are_not_text() {
    let key = b"bytes\xff";
    on_connection(|connection| {
        set(connection, key, b"a\x00\xff");
        let change = |before| request(&[b"SET", key, b"\r\n\xfe", b"IFEQ", before]);
        exchange(connection, &change(b"a\x00"), MISSING);
        exchange(connection, &change(b"a\x00\xfe"), MISSING);
        exchange(connection, &change(b"a\x00\xff"), OK);
        get(connection, key, &bulk(b"\r\n\xfe"));
    });
}

#[test]
fn large_values() {
    let mut value = vec![b'v'; 100_000];
    on_connection(|connection| {
        set(connection, b"large", &value);
        let change = |before: &[u8]| request(&[b"SET", b"large", b"value", b"IFEQ", before]);
        value[99_999] = b'w';
        exchange(connection, &change(&value), MISSING);
        value[99_999] = b'v';
        exchange(connection, &change(&value), OK);
        run(connection, "GET large", VALUE);
    });
}

#[test]
fn with_times() {
    on_connection(|connection| {
        run(connection, "SET time 1", OK);
        run(connection, "SET time 2 IFEQ 1 EX 5000", OK);
        expect_seconds_left(connection, "time", 5000);
        run(connection, "SET time 3 IFEQ 1 EX 9000", MISSING);
        run(connection, "SET time 3 IFEQ 1", MISSING);
        expect_seconds_left(connection, "time", 5000);
        run(connection, "SET time 3 KEEPTTL IFEQ 2", OK);
        expect_seconds_left(connection, "time", 5000);
        run(connection, "SET time 4 PX 9000000 IFEQ 3", OK);
        expect_seconds_left(connection, "time", 9000);
        run(connection, "SET time 5 IFEQ 4", OK);
        run(connection, "TTL time", NO_EXPIRY);
        run(connection, "SET time 6 IFEQ 4 PXAT 1", MISSING);
        run(connection, "GET time", b"$1\r\n5\r\n");
        run(connection, "SET time 6 IFEQ 5 PXAT 1", OK);
        run(connection, "EXISTS time", ZERO);
    });
}

#[test]
fn wrong_types() {
    on_connection(|connection| {
        run(connection, "RPUSH type value", ONE);
        run(connection, "SET type other IFEQ value", WRONG_TYPE);
        run(connection, "SET type other IFEQ value GET", WRONG_TYPE);
        run(connection, "SET type other IFEQ value EX 0", TIME);
        run(connection, "SET type other IFEQ value OTHER", SYNTAX);
        expect_list(connection, b"type", &[b"value"]);
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        run(connection, "SET error value", OK);
        for (options, error) in [
            ("IFEQ", SYNTAX),
            ("EX 5000 IFEQ", SYNTAX),
            ("IFEQ value NX", SYNTAX),
            ("NX IFEQ value", SYNTAX),
            ("IFEQ value XX", SYNTAX),
            ("XX IFEQ value", SYNTAX),
            ("IFEQ value IFEQ value", SYNTAX),
            ("IFEQ value OTHER", SYNTAX),
            ("IFEQ value EX x OTHER", SYNTAX),
            ("IFEQ wrong EX x", NOT_A_NUMBER),
            ("IFEQ wrong EX 0", TIME),
            ("IFEQ value PX -1", TIME),
        ] {
            println!("{options}");
            run(connection, &format!("SET error other {options}"), error);
        }
        run(connection, "GET error", VALUE);
    });
}

#[test]
fn option_names_as_values() {
    check(&[
        ("SET name IFEQ", OK),
        ("SET name NX IFEQ IFEQ", OK),
        ("SET name value IFEQ NX", OK),
        ("GET name", VALUE),
    ]);
}

#[test]
fn in_a_transaction() {
    let replies = [b"*5\r\n", OK, MISSING, OK, SYNTAX, OTHER].concat();
    check(&[
        ("MULTI", OK),
        ("SET multi value", QUEUED),
        ("SET multi other IFEQ wrong", QUEUED),
        ("SET multi other IFEQ value", QUEUED),
        ("SET multi other IFEQ", QUEUED),
        ("GET multi", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check(&[("SET watched value", OK), ("RPUSH watched-list value", ONE)]);
    check_watched(&[
        ("watched", "SET watched other IFEQ wrong", MISSING, false),
        ("watched", "SET watched other IFEQ wrong GET", VALUE, false),
        ("watched", "SET watched value IFEQ value", OK, true),
        ("watched", "SET watched other IFEQ value GET", VALUE, true),
        (
            "watched-missing",
            "SET watched-missing value IFEQ value",
            MISSING,
            false,
        ),
        (
            "watched-list",
            "SET watched-list value IFEQ value",
            WRONG_TYPE,
            false,
        ),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "SET hello value IFEQ value", b"_\r\n");
        run(connection, "SET hello value IFEQ value GET", b"_\r\n");
        run(connection, "SET hello value", OK);
        run(connection, "SET hello other IFEQ wrong", b"_\r\n");
        run(connection, "SET hello other IFEQ value", OK);
        run(connection, "SET hello value IFEQ wrong GET", OTHER);
    });
}
