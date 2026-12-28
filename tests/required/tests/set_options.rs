use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NULL: &[u8] = b"_\r\n";
const OLD: &[u8] = b"$3\r\nold\r\n";
const NEW: &[u8] = b"$3\r\nnew\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'set' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const PATIENCE: Duration = Duration::from_secs(5);

enum Left {
    Same,
    Changed,
    Nothing,
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if connection.receive_exactly(ZERO.len()) == ZERO {
            break;
        }
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn expired(connection: &mut Connection, key: &str) {
    run(connection, &format!("SET {key} old PX 1"), OK);
    run(connection, &format!("SET {key}-later old PX 5"), OK);
    wait_until_gone(connection, &format!("{key}-later"));
}

fn check_present(
    connection: &mut Connection,
    options: &str,
    reply: &[u8],
    value: &[u8],
    left: Left,
) {
    let key = format!("present-{}", options.replace(' ', "-"));
    run(connection, &format!("SET {key} old EX 5000"), OK);
    run(connection, &format!("SET {key} new {options}"), reply);
    get(connection, key.as_bytes(), value);
    match left {
        Left::Same => expect_seconds_left(connection, &key, 5000),
        Left::Changed => expect_seconds_left(connection, &key, 8000),
        Left::Nothing => run(connection, &format!("TTL {key}"), NO_EXPIRY),
    }
}

fn check_missing(
    connection: &mut Connection,
    options: &str,
    reply: &[u8],
    value: &[u8],
    time_left: bool,
) {
    let key = format!("missing-{}", options.replace(' ', "-"));
    run(connection, &format!("SET {key} new {options}"), reply);
    get(connection, key.as_bytes(), value);
    if time_left {
        expect_seconds_left(connection, &key, 8000);
    } else {
        let left: &[u8] = if value == MISSING {
            b":-2\r\n"
        } else {
            NO_EXPIRY
        };
        run(connection, &format!("TTL {key}"), left);
    }
}

fn check_refused(connection: &mut Connection, options: &str, error: &[u8]) {
    let key = format!("refused-{}", options.replace(' ', "-"));
    run(connection, &format!("SET {key} new {options}"), error);
    get(connection, key.as_bytes(), MISSING);
    check_present(connection, options, error, OLD, Left::Same);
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
fn keepttl_on_a_present_key() {
    on_connection(|connection| {
        for options in ["KEEPTTL", "keepttl", "KeepTtl", "KEEPTTL KEEPTTL"] {
            check_present(connection, options, OK, NEW, Left::Same);
        }
    });
}

#[test]
fn keepttl_on_a_missing_key() {
    on_connection(|connection| {
        for options in ["KEEPTTL", "keepttl", "KEEPTTL NX", "NX KEEPTTL"] {
            check_missing(connection, options, OK, NEW, false);
        }
        check_missing(connection, "KEEPTTL XX", MISSING, MISSING, false);
        check_missing(connection, "XX KEEPTTL", MISSING, MISSING, false);
    });
}

#[test]
fn keepttl_with_a_condition_on_a_present_key() {
    on_connection(|connection| {
        check_present(connection, "KEEPTTL NX", MISSING, OLD, Left::Same);
        check_present(connection, "NX KEEPTTL", MISSING, OLD, Left::Same);
        check_present(connection, "KEEPTTL XX", OK, NEW, Left::Same);
        check_present(connection, "xx keepttl", OK, NEW, Left::Same);
    });
}

#[test]
fn keepttl_on_a_key_without_expiry() {
    check(&[
        ("SET keep-plain old", OK),
        ("SET keep-plain new KEEPTTL", OK),
        ("GET keep-plain", NEW),
        ("TTL keep-plain", NO_EXPIRY),
    ]);
}

#[test]
fn keepttl_on_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "keep-expired");
        run(connection, "SET keep-expired new KEEPTTL", OK);
        run(connection, "GET keep-expired", NEW);
        run(connection, "TTL keep-expired", NO_EXPIRY);
    });
}

#[test]
fn keepttl_on_another_type() {
    on_connection(|connection| {
        run(connection, "RPUSH keep-list a", ONE);
        run(connection, "EXPIRE keep-list 5000", ONE);
        run(connection, "SET keep-list new KEEPTTL", OK);
        run(connection, "GET keep-list", NEW);
        expect_seconds_left(connection, "keep-list", 5000);
    });
}

#[test]
fn a_key_set_with_keepttl_still_expires() {
    on_connection(|connection| {
        run(connection, "SET keep-short old EX 5000", OK);
        run(connection, "SET keep-short old PX 200", OK);
        let set = request(&[b"SET", b"keep-short", b"new", b"XX", b"KEEPTTL"]);
        connection.send(&set);
        connection.receive_exactly(OK.len());
        wait_until_gone(connection, "keep-short");
        run(connection, "GET keep-short", MISSING);
    });
}

#[test]
fn keepttl_and_a_time_exclude_each_other() {
    on_connection(|connection| {
        for options in [
            "KEEPTTL EX 8000",
            "EX 8000 KEEPTTL",
            "KEEPTTL PX 8000000",
            "PX 8000000 KEEPTTL",
            "keepttl ex 8000",
            "px 8000000 keepttl",
            "KEEPTTL NX EX 8000",
            "KEEPTTL GET EX 8000",
            "EX 8000 GET KEEPTTL",
            "KEEPTTL EX 0",
            "KEEPTTL PX x",
        ] {
            check_refused(connection, options, SYNTAX);
        }
    });
}

#[test]
fn get_on_a_present_key() {
    on_connection(|connection| {
        for options in ["GET", "get", "GeT", "GET GET"] {
            check_present(connection, options, OLD, NEW, Left::Nothing);
        }
    });
}

#[test]
fn get_on_a_missing_key() {
    on_connection(|connection| {
        for options in ["GET", "get", "GET GET"] {
            check_missing(connection, options, MISSING, NEW, false);
        }
    });
}

#[test]
fn get_with_nx() {
    on_connection(|connection| {
        for options in ["GET NX", "NX GET", "nx get", "GET NX EX 8000"] {
            check_present(connection, options, OLD, OLD, Left::Same);
        }
        check_missing(connection, "GET NX", MISSING, NEW, false);
        check_missing(connection, "NX GET", MISSING, NEW, false);
        check_missing(connection, "NX GET EX 8000", MISSING, NEW, true);
    });
}

#[test]
fn get_with_xx() {
    on_connection(|connection| {
        for options in ["GET XX", "XX GET", "xx get"] {
            check_present(connection, options, OLD, NEW, Left::Nothing);
            check_missing(connection, options, MISSING, MISSING, false);
        }
        check_present(connection, "XX GET EX 8000", OLD, NEW, Left::Changed);
        check_missing(connection, "XX GET EX 8000", MISSING, MISSING, false);
    });
}

#[test]
fn get_with_a_time() {
    on_connection(|connection| {
        for options in [
            "GET EX 8000",
            "EX 8000 GET",
            "GET PX 8000000",
            "PX 8000000 GET",
            "ex 8000 get",
        ] {
            check_present(connection, options, OLD, NEW, Left::Changed);
            check_missing(connection, options, MISSING, NEW, true);
        }
    });
}

#[test]
fn get_with_keepttl() {
    on_connection(|connection| {
        for options in [
            "GET KEEPTTL",
            "KEEPTTL GET",
            "get keepttl",
            "XX KEEPTTL GET",
        ] {
            check_present(connection, options, OLD, NEW, Left::Same);
        }
        check_present(connection, "GET NX KEEPTTL", OLD, OLD, Left::Same);
        check_missing(connection, "GET KEEPTTL", MISSING, NEW, false);
        check_missing(connection, "KEEPTTL NX GET", MISSING, NEW, false);
    });
}

#[test]
fn get_on_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "get-expired");
        run(connection, "SET get-expired new GET", MISSING);
        run(connection, "GET get-expired", NEW);
        expired(connection, "get-expired-xx");
        run(connection, "SET get-expired-xx new XX GET", MISSING);
        run(connection, "GET get-expired-xx", MISSING);
    });
}

#[test]
fn get_on_another_type_changes_nothing() {
    on_connection(|connection| {
        for (create, key, read, reply) in [
            ("HSET hash a 1", "hash", "HGET hash a", b"$1\r\n1\r\n"),
            ("RPUSH list 1", "list", "LINDEX list 0", b"$1\r\n1\r\n"),
            ("SADD set 1", "set", "SPOP set", b"$1\r\n1\r\n"),
            ("ZADD zset 1 a", "zset", "ZSCORE zset a", b"$1\r\n1\r\n"),
        ] {
            run(connection, create, ONE);
            run(connection, &format!("EXPIRE {key} 5000"), ONE);
            for options in ["GET", "GET NX", "XX GET", "GET EX 8000", "KEEPTTL GET"] {
                run(connection, &format!("SET {key} new {options}"), WRONG_TYPE);
            }
            expect_seconds_left(connection, key, 5000);
            run(connection, read, reply);
        }
    });
}

#[test]
fn bad_options_are_found_before_another_type() {
    check(&[
        ("RPUSH bad-list a", ONE),
        ("SET bad-list new GET extra", SYNTAX),
        ("SET bad-list new GET NX XX", SYNTAX),
        ("SET bad-list new GET EX 0", TIME),
        ("SET bad-list new GET PX x", NOT_A_NUMBER),
        ("LINDEX bad-list 0", b"$1\r\na\r\n"),
    ]);
}

#[test]
fn bad_options_with_get_and_keepttl() {
    on_connection(|connection| {
        for options in [
            "GET extra",
            "extra GET",
            "KEEPTTL extra",
            "KEEPTTL 8000",
            "GET 8000",
            "GET NX XX",
            "KEEPTTL XX NX",
            "GET EX",
            "GET EX 8000 PX 8000000",
        ] {
            check_refused(connection, options, SYNTAX);
        }
        for options in ["EX GET", "PX KEEPTTL", "GET EX x", "PX 1.5 GET"] {
            check_refused(connection, options, NOT_A_NUMBER);
        }
        for options in ["GET EX 0", "EX -1 GET", "NX GET PX 0"] {
            check_refused(connection, options, TIME);
        }
    });
}

#[test]
fn option_names_as_key_and_value() {
    check(&[
        ("SET GET KEEPTTL", OK),
        ("SET GET GET GET", b"$7\r\nKEEPTTL\r\n"),
        ("GET GET", b"$3\r\nGET\r\n"),
        ("SET KEEPTTL KEEPTTL KEEPTTL", OK),
        ("GET KEEPTTL", b"$7\r\nKEEPTTL\r\n"),
    ]);
}

#[test]
fn get_answers_empty_binary_and_large_values() {
    let every: Vec<u8> = (0..=255).collect();
    let large = vec![b'v'; 300_000];
    on_connection(|connection| {
        let mut before = MISSING.to_vec();
        for value in [b"".as_slice(), &every, &large, b"12345", b"end"] {
            let set = request(&[b"SET", b"values", value, b"GET"]);
            exchange(connection, &set, &before);
            before = bulk(value);
            get(connection, b"values", &before);
        }
    });
}

#[test]
fn get_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "SET hello new XX GET", NULL);
        run(connection, "GET hello", NULL);
        run(connection, "SET hello old GET", NULL);
        run(connection, "SET hello new NX GET", OLD);
        run(connection, "SET hello new NX KEEPTTL", NULL);
        run(connection, "SET hello new GET", OLD);
        run(connection, "SET hello-nx new NX GET", NULL);
        run(connection, "GET hello-nx", NEW);
        run(connection, "RPUSH hello-list a", ONE);
        run(connection, "SET hello-list new GET", WRONG_TYPE);
    });
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"SET inline old EX 5000\r\n", OK);
        exchange(connection, b"set inline new get keepttl\r\n", OLD);
        exchange(connection, b"GET inline\r\n", NEW);
        expect_seconds_left(connection, "inline", 5000);
    });
}
