use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection, request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const COUNT: &[u8] = b"-ERR wrong number of arguments for 'setex' command\r\n";
const INVALID: &[u8] = b"-ERR invalid expire time in 'setex' command\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const PATIENCE: Duration = Duration::from_secs(10);

fn check_refused(key: &str, times: &[&str], error: &[u8]) {
    on_connection(|connection| {
        run(connection, &format!("SETEX {key} 5000 value"), OK);
        for time in times {
            let set = request(&[b"SETEX", key.as_bytes(), time.as_bytes(), b"other"]);
            exchange(connection, &set, error);
            get(connection, key.as_bytes(), VALUE);
        }
        expect_seconds_left(connection, key, 5000);
        let set = request(&[b"SETEX", b"setex-none", times[0].as_bytes(), b"other"]);
        exchange(connection, &set, error);
        get(connection, b"setex-none", MISSING);
    });
}

#[test]
fn value_and_expiry() {
    on_connection(|connection| {
        run(connection, "SETEX setex-new 5000 value", OK);
        run(connection, "GET setex-new", VALUE);
        expect_seconds_left(connection, "setex-new", 5000);
        run(connection, "setex setex-new 8000 other", OK);
        run(connection, "GET setex-new", b"$5\r\nother\r\n");
        expect_seconds_left(connection, "setex-new", 8000);
    });
}

#[test]
fn replaces_a_value_without_expiry() {
    on_connection(|connection| {
        run(connection, "SET setex-plain value", OK);
        run(connection, "SETEX setex-plain 5000 other", OK);
        run(connection, "GET setex-plain", b"$5\r\nother\r\n");
        expect_seconds_left(connection, "setex-plain", 5000);
        run(connection, "SET setex-plain value", OK);
        run(connection, "TTL setex-plain", b":-1\r\n");
    });
}

#[test]
fn replaces_a_hash() {
    on_connection(|connection| {
        run(connection, "HSET setex-hash a 1", b":1\r\n");
        run(connection, "SETEX setex-hash 0 value", INVALID);
        run(connection, "SETEX setex-hash x value", NOT_A_NUMBER);
        run(connection, "HGET setex-hash a", b"$1\r\n1\r\n");
        run(connection, "SETEX setex-hash 5000 value", OK);
        run(connection, "GET setex-hash", VALUE);
        expect_seconds_left(connection, "setex-hash", 5000);
    });
}

#[test]
fn empty_and_binary_values() {
    let every: Vec<u8> = (0..=255).collect();
    on_connection(|connection| {
        for value in [b"", every.as_slice()] {
            let set = request(&[b"SETEX", &every, b"5000", value]);
            exchange(connection, &set, OK);
            get(connection, &every, &bulk(value));
        }
    });
}

#[test]
fn zero_and_negative_times() {
    let times = ["0", "-1", "-5000", "-9223372036854775808"];
    check_refused("setex-negative", &times, INVALID);
}

#[test]
fn times_that_are_no_numbers() {
    let times = ["x", "", "1.5", "+5", "05", " 5", "5 ", "5x", "1e3", "-0"];
    check_refused("setex-text", &times, NOT_A_NUMBER);
}

#[test]
fn times_that_are_too_large() {
    let times = [
        "9223372036854775",
        "9223372036854776",
        "9223372036854775807",
    ];
    check_refused("setex-large", &times, INVALID);
    let times = [
        "9223372036854775808",
        "-9223372036854775809",
        "99999999999999999999",
    ];
    check_refused("setex-larger", &times, NOT_A_NUMBER);
}

#[test]
fn a_very_large_time() {
    on_connection(|connection| {
        run(connection, "SETEX setex-far 9000000000000000 value", OK);
        run(connection, "GET setex-far", VALUE);
        expect_seconds_left(connection, "setex-far", 9_000_000_000_000_000);
    });
}

#[test]
fn wrong_number_of_arguments() {
    check(&[
        ("SET setex-count value", OK),
        ("SETEX", COUNT),
        ("SETEX setex-count", COUNT),
        ("SETEX setex-count 5000", COUNT),
        ("setex setex-count 5000 a b", COUNT),
        ("SETEX setex-count 5000 a NX", COUNT),
        ("GET setex-count", VALUE),
        ("TTL setex-count", b":-1\r\n"),
    ]);
}

#[test]
fn arguments_are_counted_before_the_time_is_read() {
    check(&[
        ("SETEX setex-first 0", COUNT),
        ("SETEX setex-first x", COUNT),
        ("SETEX setex-first 0 a b", COUNT),
        ("SETEX setex-first x a b", COUNT),
        ("EXISTS setex-first", b":0\r\n"),
    ]);
}

#[test]
fn the_key_expires() {
    on_connection(|connection| {
        run(connection, "SETEX setex-short 1 value", OK);
        let deadline = Instant::now() + PATIENCE;
        loop {
            connection.send(&request(&[b"EXISTS", b"setex-short"]));
            if connection.receive_exactly(4) == b":0\r\n" {
                break;
            }
            assert!(Instant::now() < deadline, "the key does not expire");
            sleep(Duration::from_millis(10));
        }
        run(connection, "GET setex-short", MISSING);
        run(connection, "TTL setex-short", b":-2\r\n");
    });
}

#[test]
fn inside_a_transaction() {
    let replies = [b"*4\r\n", OK, INVALID, NOT_A_NUMBER, VALUE].concat();
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "SETEX setex-inside 5000 value",
            "SETEX setex-inside 0 other",
            "SETEX setex-inside x other",
            "GET setex-inside",
        ] {
            run(connection, line, QUEUED);
        }
        run(connection, "EXEC", &replies);
        expect_seconds_left(connection, "setex-inside", 5000);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("SETEX setex-aborted 5000 value", QUEUED),
        ("SETEX setex-aborted 5000", COUNT),
        ("EXEC", ABORTED),
        ("EXISTS setex-aborted", b":0\r\n"),
    ]);
}
