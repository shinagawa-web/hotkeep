use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const OTHER: &[u8] = b"$5\r\nother\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const COUNT: &[u8] = b"-ERR invalid numkeys value or out of range\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'msetex' command\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'msetex' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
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

fn expect_time_left(connection: &mut Connection, keys: &[&str]) {
    for key in keys {
        expect_seconds_left(connection, key, 5000);
    }
}

#[test]
fn without_options() {
    check(&[
        ("SET plain-a old EX 5000", OK),
        ("MSETEX 2 plain-a value plain-b other", ONE),
        ("GET plain-a", VALUE),
        ("GET plain-b", OTHER),
        ("TTL plain-a", b":-1\r\n"),
        ("TTL plain-b", b":-1\r\n"),
        ("msetex 1 plain-a other", ONE),
        ("GET plain-a", OTHER),
    ]);
}

#[test]
fn with_each_time() {
    let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + Duration::from_secs(5000);
    on_connection(|connection| {
        for option in [
            "EX 5000".to_string(),
            "px 5000000".to_string(),
            format!("EXAT {}", end.as_secs()),
            format!("PXAT {}", end.as_millis()),
            "EX 9000 EX 5000".to_string(),
        ] {
            println!("{option}");
            run(connection, "MSETEX 2 time-a old time-b old", ONE);
            let line = format!("MSETEX 2 time-a value time-b other {option}");
            run(connection, &line, ONE);
            expect_time_left(connection, &["time-a", "time-b"]);
            run(
                connection,
                "MGET time-a time-b",
                &[b"*2\r\n", VALUE, OTHER].concat(),
            );
        }
    });
}

#[test]
fn with_keepttl() {
    on_connection(|connection| {
        run(connection, "SET keep-a old EX 5000", OK);
        run(
            connection,
            "MSETEX 2 keep-a value keep-b value KEEPTTL",
            ONE,
        );
        run(connection, "MSETEX 1 keep-a other keepttl KEEPTTL", ONE);
        expect_time_left(connection, &["keep-a"]);
        run(connection, "GET keep-a", OTHER);
        run(connection, "TTL keep-b", b":-1\r\n");
    });
}

#[test]
fn only_when_all_are_missing() {
    check(&[
        ("MSETEX 2 nx-a value nx-b value NX", ONE),
        ("MSETEX 2 nx-a other nx-b other NX", ZERO),
        ("MSETEX 2 nx-c other nx-b other NX", ZERO),
        ("MSETEX 2 nx-b other nx-c other nx EX 5000", ZERO),
        ("EXISTS nx-c", ZERO),
        ("GET nx-b", VALUE),
        ("TTL nx-b", b":-1\r\n"),
        ("MSETEX 1 nx-a other NX NX", ZERO),
    ]);
}

#[test]
fn only_when_all_are_there() {
    on_connection(|connection| {
        run(connection, "MSETEX 2 xx-a value xx-b value XX", ZERO);
        run(connection, "SET xx-a value", OK);
        run(connection, "MSETEX 2 xx-a other xx-b other XX", ZERO);
        run(connection, "MSETEX 2 xx-b other xx-a other XX", ZERO);
        run(connection, "EXISTS xx-b", ZERO);
        run(connection, "GET xx-a", VALUE);
        run(connection, "SET xx-b value", OK);
        run(connection, "MSETEX 2 xx-a other xx-b other EX 5000 xx", ONE);
        expect_time_left(connection, &["xx-a", "xx-b"]);
        run(connection, "MSETEX 2 xx-b value xx-a value XX KEEPTTL", ONE);
        expect_time_left(connection, &["xx-a", "xx-b"]);
        run(connection, "GET xx-a", VALUE);
    });
}

#[test]
fn the_same_key_twice() {
    check(&[
        ("MSETEX 2 twice value twice other", ONE),
        ("GET twice", OTHER),
        ("DEL twice", ONE),
        ("MSETEX 2 twice other twice value NX", ONE),
        ("GET twice", VALUE),
    ]);
}

#[test]
fn time_in_the_past() {
    check(&[
        ("SET past-a value", OK),
        ("MSETEX 2 past-a value past-b value EXAT 1", ONE),
        ("EXISTS past-a past-b", ZERO),
        ("MSETEX 2 past-a value past-a value PXAT 1", ONE),
        ("GET past-a", MISSING),
        ("MSETEX 1 past-a value PXAT 1 XX", ZERO),
    ]);
}

#[test]
fn over_other_types() {
    check(&[
        ("RPUSH list value", ONE),
        ("MSETEX 1 list value NX", ZERO),
        ("TYPE list", b"+list\r\n"),
        ("MSETEX 1 list value XX", ONE),
        ("GET list", VALUE),
        ("HSET hash field value", ONE),
        ("MSETEX 1 hash value", ONE),
        ("GET hash", VALUE),
    ]);
}

#[test]
fn bytes_and_option_names() {
    on_connection(|connection| {
        let line = request(&[b"MSETEX", b"2", b"\xff\x00", b"\r\n\xfe", b"\xff", b""]);
        exchange(connection, &line, ONE);
        get(connection, b"\xff\x00", &bulk(b"\r\n\xfe"));
        get(connection, b"\xff", &bulk(b""));
        run(connection, "MSETEX 2 EX NX XX PX EX 5000", ONE);
        run(connection, "GET EX", &bulk(b"NX"));
        run(connection, "GET XX", &bulk(b"PX"));
        expect_time_left(connection, &["EX", "XX"]);
    });
}

#[test]
fn many_keys() {
    let keys: Vec<_> = (0..500).map(|number| format!("many-{number}")).collect();
    let mut words: Vec<&[u8]> = vec![b"MSETEX", b"500"];
    words.extend(keys.iter().flat_map(|key| [key.as_bytes(), key.as_bytes()]));
    on_connection(|connection| {
        exchange(connection, &request(&words), ONE);
        for key in &keys {
            get(connection, key.as_bytes(), &bulk(key.as_bytes()));
        }
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        run(connection, "SET error value", OK);
        for (count, options, error) in [
            ("0", "", COUNT),
            ("-1", "", COUNT),
            ("x", "", COUNT),
            ("1.0", "", COUNT),
            ("2147483648", "", COUNT),
            ("9223372036854775808", "", COUNT),
            ("0", " OTHER", COUNT),
            ("2", "", SYNTAX),
            ("2", " more", SYNTAX),
            ("2147483647", "", SYNTAX),
            ("1", " OTHER", SYNTAX),
            ("1", " more other", SYNTAX),
            ("1", " GET", SYNTAX),
            ("1", " EX", SYNTAX),
            ("1", " NX XX", SYNTAX),
            ("1", " XX NX", SYNTAX),
            ("1", " EX 5 PX 5", SYNTAX),
            ("1", " KEEPTTL EX 5", SYNTAX),
            ("1", " EXAT 5 KEEPTTL", SYNTAX),
            ("1", " EX x OTHER", SYNTAX),
            ("1", " EX 0 OTHER", SYNTAX),
            ("1", " EX x", NOT_A_NUMBER),
            ("1", " NX PX 1.5", NOT_A_NUMBER),
            ("1", " EX 0", TIME),
            ("1", " NX EX -1", TIME),
            ("1", " PXAT 0", TIME),
            ("1", " EX 9223372036854775807", TIME),
        ] {
            println!("{count}{options}");
            let line = format!("MSETEX {count} error other{options}");
            run(connection, &line, error);
        }
        run(connection, "GET error", VALUE);
        for line in ["MSETEX", "MSETEX 1", "MSETEX 1 error", "MSETEX x error"] {
            run(connection, line, ARGUMENTS);
        }
    });
}

#[test]
fn in_a_transaction() {
    let replies = [b"*5\r\n", ONE, ZERO, SYNTAX, VALUE, MISSING].concat();
    check(&[
        ("MULTI", OK),
        ("MSETEX 2 multi-a value multi-b value", QUEUED),
        ("MSETEX 2 multi-a other multi-c other XX", QUEUED),
        ("MSETEX 2 multi-a other", QUEUED),
        ("GET multi-b", QUEUED),
        ("GET multi-c", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check_watched(&[
        (
            "watched-b",
            "MSETEX 2 watched-a value watched-b value XX",
            ZERO,
            false,
        ),
        (
            "watched-b",
            "MSETEX 2 watched-a value watched-b value NX",
            ONE,
            true,
        ),
        (
            "watched-b",
            "MSETEX 2 watched-a value watched-b value NX",
            ZERO,
            false,
        ),
        (
            "watched-b",
            "MSETEX 2 watched-a value watched-b value",
            ONE,
            true,
        ),
        (
            "watched-b",
            "MSETEX 2 watched-a value watched-b value EX 0",
            TIME,
            false,
        ),
        ("watched-b", "MSETEX 1 watched-a value", ONE, false),
    ]);
}
