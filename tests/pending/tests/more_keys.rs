use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, check, exchange, expect_seconds_left, on_connection, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NO_KEY: &[u8] = b":-2\r\n";
const NONE: &[u8] = b"+none\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'pexpire' command\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const SLACK: i64 = 100_000;
const MANY: usize = 1000;

const TYPES: [(&str, &str, &[u8]); 5] = [
    ("string", "SETEX string 5000 value", OK),
    ("hash", "HSET hash a 1", ONE),
    ("list", "RPUSH list a", ONE),
    ("set", "SADD set a", ONE),
    ("zset", "ZADD zset 1 a", ONE),
];

fn pttl(connection: &mut Connection, key: &str) -> i64 {
    connection.send(&request(&[b"PTTL", key.as_bytes()]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    match reply.trim_end().strip_prefix(':').map(str::parse) {
        Some(Ok(left)) => left,
        _ => panic!("PTTL was answered {reply:?}"),
    }
}

fn check_pttl(connection: &mut Connection, key: &str, most: i64) {
    let left = pttl(connection, key);
    assert!(
        (most - SLACK..=most).contains(&left),
        "{key} has {left} milliseconds left of {most}"
    );
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    while pttl(connection, key) != -2 {
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn expired(connection: &mut Connection, key: &str) {
    run(connection, &format!("SET {key} old PX 1"), OK);
    run(connection, &format!("SET {key}-later old PX 5"), OK);
    wait_until_gone(connection, &format!("{key}-later"));
}

fn check_refused(key: &str, times: &[&str], error: &[u8]) {
    on_connection(|connection| {
        run(connection, &format!("SETEX {key} 5000 value"), OK);
        for time in times {
            for key in [key, "refused-missing"] {
                let pexpire = request(&[b"PEXPIRE", key.as_bytes(), time.as_bytes()]);
                exchange(connection, &pexpire, error);
            }
        }
        run(connection, &format!("GET {key}"), VALUE);
        check_pttl(connection, key, 5_000_000);
    });
}

#[test]
fn pexpire_a_present_key() {
    on_connection(|connection| {
        run(connection, "SET present value", OK);
        run(connection, "PEXPIRE present 5000000", ONE);
        check_pttl(connection, "present", 5_000_000);
        expect_seconds_left(connection, "present", 5000);
        run(connection, "pexpire present 8000000", ONE);
        check_pttl(connection, "present", 8_000_000);
        run(connection, "PeXpIrE present 2000000", ONE);
        check_pttl(connection, "present", 2_000_000);
        run(connection, "GET present", VALUE);
    });
}

#[test]
fn pexpire_a_missing_key() {
    check(&[
        ("PEXPIRE missing 5000000", ZERO),
        ("PEXPIRE missing 0", ZERO),
        ("PEXPIRE missing -1", ZERO),
        ("PTTL missing", NO_KEY),
        ("SET missing value", OK),
        ("PTTL missing", NO_EXPIRY),
    ]);
}

#[test]
fn pexpire_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "pexpire-expired");
        run(connection, "PEXPIRE pexpire-expired 5000000", ZERO);
        run(connection, "EXISTS pexpire-expired", ZERO);
    });
}

#[test]
fn pexpire_with_zero_and_negative_times() {
    on_connection(|connection| {
        for time in [
            "0",
            "-1",
            "-5000000",
            "-9223372036854775807",
            "-9223372036854775808",
        ] {
            run(connection, "SETEX at-once 5000 value", OK);
            run(connection, &format!("PEXPIRE at-once {time}"), ONE);
            run(connection, "GET at-once", MISSING);
            run(connection, "PTTL at-once", NO_KEY);
            run(connection, "UNLINK at-once", ZERO);
        }
        run(connection, "SET at-once value", OK);
        run(connection, "PTTL at-once", NO_EXPIRY);
    });
}

#[test]
fn pexpire_with_times_that_are_no_numbers() {
    let times = [
        "x", "", "1.5", "+5", "05", " 5", "5 ", "5x", "1e3", "-0", "0x10", "5\n",
    ];
    check_refused("text", &times, NOT_A_NUMBER);
}

#[test]
fn pexpire_with_times_that_are_too_large() {
    let times = ["9223372036854775807", "9223372036854775000"];
    check_refused("large", &times, TIME);
    let times = [
        "9223372036854775808",
        "-9223372036854775809",
        "99999999999999999999",
    ];
    check_refused("larger", &times, NOT_A_NUMBER);
}

#[test]
fn pexpire_with_a_very_large_time() {
    on_connection(|connection| {
        run(connection, "SET far value", OK);
        run(connection, "PEXPIRE far 9000000000000000000", ONE);
        check_pttl(connection, "far", 9_000_000_000_000_000_000);
        expect_seconds_left(connection, "far", 9_000_000_000_000_000);
        run(connection, "GET far", VALUE);
    });
}

#[test]
fn pexpire_and_persist_every_type() {
    on_connection(|connection| {
        for (kind, create, reply) in TYPES {
            let key = format!("every-{kind}");
            let create = create.replacen(kind, &key, 1);
            run(connection, &create, reply);
            run(connection, &format!("PEXPIRE {key} 8000000"), ONE);
            check_pttl(connection, &key, 8_000_000);
            run(connection, &format!("PERSIST {key}"), ONE);
            run(connection, &format!("PTTL {key}"), NO_EXPIRY);
            run(connection, &format!("PEXPIRE {key} 0"), ONE);
            run(connection, &format!("EXISTS {key}"), ZERO);
        }
    });
}

#[test]
fn a_key_expires_after_its_time() {
    on_connection(|connection| {
        run(connection, "SETEX short 5000 value", OK);
        let start = Instant::now();
        run(connection, "PEXPIRE short 100", ONE);
        wait_until_gone(connection, "short");
        let lifetime = start.elapsed();
        assert!(
            lifetime >= Duration::from_millis(95),
            "gone after {lifetime:?}"
        );
        run(connection, "GET short", MISSING);
    });
}

#[test]
fn pttl_of_keys_set_in_different_ways() {
    on_connection(|connection| {
        run(connection, "SET ways value", OK);
        run(connection, "PTTL ways", NO_EXPIRY);
        run(connection, "SET ways value PX 5000000", OK);
        check_pttl(connection, "ways", 5_000_000);
        run(connection, "SET ways value EX 8000", OK);
        check_pttl(connection, "ways", 8_000_000);
        run(connection, "EXPIRE ways 2000", ONE);
        check_pttl(connection, "ways", 2_000_000);
        run(connection, "SET ways value", OK);
        run(connection, "pttl ways", NO_EXPIRY);
        run(connection, "DEL ways", ONE);
        run(connection, "PtTl ways", NO_KEY);
    });
}

#[test]
fn pttl_goes_down_in_milliseconds() {
    on_connection(|connection| {
        run(connection, "SET down value PX 5000000", OK);
        let first = pttl(connection, "down");
        sleep(Duration::from_millis(30));
        let second = pttl(connection, "down");
        assert!(second <= first - 25, "{first} and then {second}");
        assert!(second > 5_000_000 - SLACK, "{second} left");
    });
}

#[test]
fn persist_with_and_without_an_expiry() {
    check(&[
        ("PERSIST persist", ZERO),
        ("SET persist value", OK),
        ("PERSIST persist", ZERO),
        ("SETEX persist 5000 value", OK),
        ("PERSIST persist", ONE),
        ("TTL persist", NO_EXPIRY),
        ("PERSIST persist", ZERO),
        ("GET persist", VALUE),
        ("EXPIRE persist 5000", ONE),
        ("persist persist", ONE),
        ("PTTL persist", NO_EXPIRY),
    ]);
}

#[test]
fn a_key_outlives_its_time_after_persist() {
    on_connection(|connection| {
        run(connection, "SET outlives value PX 200", OK);
        connection.send(&request(&[b"PERSIST", b"outlives"]));
        if connection.receive_exactly(ONE.len()) == ONE {
            run(connection, "SET outlives-later value PX 250", OK);
            wait_until_gone(connection, "outlives-later");
            run(connection, "GET outlives", VALUE);
        }
    });
}

#[test]
fn persist_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "persist-expired");
        run(connection, "PERSIST persist-expired", ZERO);
        run(connection, "PTTL persist-expired", NO_KEY);
    });
}

#[test]
fn type_of_each_type() {
    on_connection(|connection| {
        for (kind, create, reply) in TYPES {
            let key = format!("type-{kind}");
            run(connection, &format!("TYPE {key}"), NONE);
            run(connection, &create.replacen(kind, &key, 1), reply);
            for command in ["TYPE", "type", "TyPe"] {
                let expected = format!("+{kind}\r\n");
                run(connection, &format!("{command} {key}"), expected.as_bytes());
            }
            run(connection, &format!("DEL {key}"), ONE);
            run(connection, &format!("TYPE {key}"), NONE);
        }
    });
}

#[test]
fn type_of_numbers_and_emptied_keys() {
    check(&[
        ("INCR type-number", ONE),
        ("TYPE type-number", b"+string\r\n"),
        ("RPUSH type-changes a", ONE),
        ("LPOP type-changes", b"$1\r\na\r\n"),
        ("TYPE type-changes", NONE),
        ("SADD type-changes a", ONE),
        ("TYPE type-changes", b"+set\r\n"),
        ("SET type-changes value", OK),
        ("TYPE type-changes", b"+string\r\n"),
    ]);
}

#[test]
fn type_of_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "type-expired");
        run(connection, "TYPE type-expired", NONE);
    });
}

#[test]
fn unlink_one_and_several_keys() {
    check(&[
        ("UNLINK unlink-1", ZERO),
        ("SET unlink-1 value", OK),
        ("UNLINK unlink-1", ONE),
        ("GET unlink-1", MISSING),
        ("SET unlink-1 value", OK),
        ("SET unlink-3 value", OK),
        ("SET unlink-4 value", OK),
        ("unlink unlink-1 unlink-2 unlink-3", b":2\r\n"),
        ("EXISTS unlink-1 unlink-2 unlink-3 unlink-4", ONE),
        ("UnLiNk unlink-4", ONE),
    ]);
}

#[test]
fn unlink_equal_keys() {
    check(&[
        ("SET equal-1 value", OK),
        ("SET equal-2 value", OK),
        ("UNLINK equal-1 equal-1 equal-2 equal-1", b":2\r\n"),
        ("UNLINK equal-1 equal-1", ZERO),
    ]);
}

#[test]
fn unlink_every_type() {
    on_connection(|connection| {
        for (kind, create, reply) in TYPES {
            run(connection, create, reply);
            run(connection, &format!("UNLINK {kind}"), ONE);
            run(connection, &format!("EXISTS {kind}"), ZERO);
            run(connection, create, reply);
        }
        run(connection, "UNLINK string hash list set zset", b":5\r\n");
        run(connection, "EXISTS string hash list set zset", ZERO);
    });
}

#[test]
fn unlink_removes_the_expiry() {
    check(&[
        ("SETEX unlink-expiry 5000 value", OK),
        ("UNLINK unlink-expiry", ONE),
        ("PTTL unlink-expiry", NO_KEY),
        ("SET unlink-expiry value", OK),
        ("PTTL unlink-expiry", NO_EXPIRY),
    ]);
}

#[test]
fn unlink_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "unlink-expired");
        run(connection, "SET unlink-present value", OK);
        run(connection, "UNLINK unlink-expired unlink-present", ONE);
    });
}

#[test]
fn unlink_many_keys_and_a_large_list() {
    let mut values: Vec<&[u8]> = vec![b"RPUSH", b"large-list"];
    values.resize(MANY + 2, b"value");
    let keys: Vec<_> = (0..MANY).map(|number| format!("many-{number}")).collect();
    let mut unlink: Vec<&[u8]> = vec![b"UNLINK", b"large-list"];
    unlink.extend(keys.iter().map(String::as_bytes));
    on_connection(|connection| {
        exchange(connection, &request(&values), b":1000\r\n");
        for key in keys.iter().step_by(4) {
            run(connection, &format!("SET {key} value"), OK);
        }
        exchange(connection, &request(&unlink), b":251\r\n");
        exchange(connection, &request(&unlink), ZERO);
    });
}

#[test]
fn empty_and_binary_keys() {
    let every: Vec<u8> = (0..=255).collect();
    on_connection(|connection| {
        for key in [b"".as_slice(), &every] {
            for (words, reply) in [
                (vec![b"SETEX", key, b"5000", b"value"], OK),
                (vec![b"PEXPIRE", key, b"8000000"], ONE),
                (vec![b"PERSIST", key], ONE),
                (vec![b"PTTL", key], NO_EXPIRY),
                (vec![b"TYPE", key], b"+string\r\n"),
                (vec![b"UNLINK", key], ONE),
                (vec![b"TYPE", key], NONE),
            ] {
                exchange(connection, &request(&words), reply);
            }
        }
    });
}

#[test]
fn inline_and_in_one_piece() {
    let requests = b"SET inline value\r\nPTTL inline\r\nPERSIST inline\r\n\
        PEXPIRE inline 5000000\r\nPERSIST inline\r\nTYPE inline\r\n\
        UNLINK inline \"inline\"\r\nTYPE inline\r\nPTTL inline\r\n";
    let replies = [
        OK,
        NO_EXPIRY,
        ZERO,
        ONE,
        ONE,
        b"+string\r\n",
        ONE,
        NONE,
        NO_KEY,
    ];
    on_connection(|connection| exchange(connection, requests, &replies.concat()));
}
