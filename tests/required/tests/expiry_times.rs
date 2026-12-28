use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Connection, OK, check, exchange, expect_seconds_left, on_connection, request, run};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NO_KEY: &[u8] = b":-2\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const MANY: usize = 1000;

fn now() -> i64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    time.as_millis().try_into().unwrap()
}

fn number(connection: &mut Connection, line: &str) -> i64 {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    match reply.trim_end().strip_prefix(':').map(str::parse) {
        Some(Ok(number)) => number,
        _ => panic!("{line} was answered {reply:?}"),
    }
}

fn wait_until_gone(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    while number(connection, &format!("EXISTS {key}")) == 1 {
        assert!(Instant::now() < deadline, "{key} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn check_times(key: &str, command: &str, times: &[(i64, i64, i64)]) {
    on_connection(|connection| {
        run(connection, &format!("SET {key} value"), OK);
        for (time, seconds, milliseconds) in times {
            run(connection, &format!("{command} {key} {time}"), ONE);
            let expected = format!(":{seconds}\r\n");
            run(
                connection,
                &format!("EXPIRETIME {key}"),
                expected.as_bytes(),
            );
            let expected = format!(":{milliseconds}\r\n");
            run(
                connection,
                &format!("PEXPIRETIME {key}"),
                expected.as_bytes(),
            );
        }
        run(connection, &format!("GET {key}"), b"$5\r\nvalue\r\n");
    });
}

fn check_past(key: &str, command: &str, times: &[&str]) {
    on_connection(|connection| {
        for time in times {
            for start in ["SET KEY value", "SET KEY value EX 5000", "RPUSH KEY a"] {
                let reply = if start.starts_with('S') { OK } else { ONE };
                run(connection, &start.replace("KEY", key), reply);
                run(connection, &format!("{command} {key} {time}"), ONE);
                run(connection, &format!("EXISTS {key}"), ZERO);
                run(connection, &format!("PEXPIRETIME {key}"), NO_KEY);
                run(connection, &format!("{command} {key} {time}"), ZERO);
            }
        }
        run(connection, &format!("SET {key} value"), OK);
        run(connection, &format!("PEXPIRETIME {key}"), NO_EXPIRY);
    });
}

#[test]
fn expireat_in_the_future() {
    check_times(
        "seconds",
        "EXPIREAT",
        &[
            (5_000_000_000, 5_000_000_000, 5_000_000_000_000),
            (4_000_000_001, 4_000_000_001, 4_000_000_001_000),
            (1_000_000_000_000, 1_000_000_000_000, 1_000_000_000_000_000),
            (
                9_223_372_036_854_775,
                9_223_372_036_854_775,
                9_223_372_036_854_775_000,
            ),
            (5_000_000_000, 5_000_000_000, 5_000_000_000_000),
        ],
    );
}

#[test]
fn pexpireat_in_the_future() {
    check_times(
        "milliseconds",
        "PEXPIREAT",
        &[
            (5_000_000_000_000, 5_000_000_000, 5_000_000_000_000),
            (5_000_000_000_001, 5_000_000_000, 5_000_000_000_001),
            (5_000_000_000_499, 5_000_000_000, 5_000_000_000_499),
            (5_000_000_000_500, 5_000_000_001, 5_000_000_000_500),
            (5_000_000_000_999, 5_000_000_001, 5_000_000_000_999),
            (i64::MAX, 9_223_372_036_854_776, i64::MAX),
            (4_000_000_000_000, 4_000_000_000, 4_000_000_000_000),
        ],
    );
}

#[test]
fn time_left_after_expireat() {
    on_connection(|connection| {
        run(connection, "SET left value EX 8000", OK);
        let seconds = now() / 1000 + 5000;
        run(connection, &format!("EXPIREAT left {seconds}"), ONE);
        expect_seconds_left(connection, "left", 5000);
        let milliseconds = now() + 2_000_000;
        run(connection, &format!("pexpireat left {milliseconds}"), ONE);
        expect_seconds_left(connection, "left", 2000);
        run(connection, &format!("ExpireAt left {seconds}"), ONE);
        expect_seconds_left(connection, "left", 5000);
        run(connection, "PERSIST left", ONE);
        run(connection, "EXPIRETIME left", NO_EXPIRY);
    });
}

#[test]
fn times_of_other_commands() {
    on_connection(|connection| {
        for (line, reply) in [
            ("SET other-times value EX 5000", OK),
            ("SET other-times value PX 5000000", OK),
            ("SETEX other-times 5000 value", OK),
            ("EXPIRE other-times 5000", ONE),
            ("PEXPIRE other-times 5000000", ONE),
        ] {
            let before = now() + 5_000_000;
            run(connection, line, reply);
            let after = now() + 5_000_000;
            let time = number(connection, "PEXPIRETIME other-times");
            assert!(
                (before - 5..=after + 5).contains(&time),
                "{line} gives {time}, not between {before} and {after}"
            );
            let seconds = number(connection, "EXPIRETIME other-times");
            assert_eq!(seconds, (time + 500) / 1000, "{line} gives {time}");
        }
    });
}

#[test]
fn expireat_in_the_past() {
    check_past(
        "past",
        "EXPIREAT",
        &["1", "0", "-1", "1000000000", "-9223372036854775"],
    );
}

#[test]
fn pexpireat_in_the_past() {
    check_past(
        "past-milliseconds",
        "PEXPIREAT",
        &["1", "0", "-1", "1000000000000", "-9223372036854775808"],
    );
}

#[test]
fn a_key_goes_at_its_time() {
    on_connection(|connection| {
        run(connection, "SET goes value", OK);
        let time = now() + 100;
        run(connection, &format!("PEXPIREAT goes {time}"), ONE);
        wait_until_gone(connection, "goes");
        let gone = now();
        assert!(gone >= time, "gone at {gone}, not at {time}");
        run(connection, "EXPIRETIME goes", NO_KEY);
        run(connection, "PEXPIRETIME goes", NO_KEY);
        run(connection, "EXPIREAT goes 5000000000", ZERO);
        run(connection, "PEXPIREAT goes 5000000000000", ZERO);
        run(connection, "TOUCH goes", ZERO);
        run(connection, "EXISTS goes", ZERO);
    });
}

#[test]
fn missing_keys_and_keys_without_expiry() {
    check(&[
        ("EXPIREAT none 5000000000", ZERO),
        ("PEXPIREAT none 5000000000000", ZERO),
        ("EXPIREAT none 0", ZERO),
        ("PEXPIREAT none -1", ZERO),
        ("EXPIRETIME none", NO_KEY),
        ("PEXPIRETIME none", NO_KEY),
        ("SET none value", OK),
        ("EXPIRETIME none", NO_EXPIRY),
        ("PEXPIRETIME none", NO_EXPIRY),
        ("expiretime none", NO_EXPIRY),
        ("pexpiretime none", NO_EXPIRY),
    ]);
}

#[test]
fn every_type() {
    on_connection(|connection| {
        for (line, reply) in [
            ("SET every value", OK),
            ("HSET every a 1", ONE),
            ("RPUSH every a", ONE),
            ("SADD every a", ONE),
            ("ZADD every 1 a", ONE),
        ] {
            run(connection, line, reply);
            run(connection, "TOUCH every", ONE);
            run(connection, "EXPIREAT every 5000000000", ONE);
            run(connection, "PEXPIRETIME every", b":5000000000000\r\n");
            run(connection, "PEXPIREAT every 5000000001000", ONE);
            run(connection, "EXPIRETIME every", b":5000000001\r\n");
            run(connection, "EXPIREAT every 1", ONE);
            run(connection, "TYPE every", b"+none\r\n");
        }
    });
}

#[test]
fn touch_counts_present_keys() {
    check(&[
        ("TOUCH touch-1", ZERO),
        ("SET touch-1 value", OK),
        ("SET touch-2 value EX 5000", OK),
        ("EXPIREAT touch-2 5000000000", ONE),
        ("TOUCH touch-1", ONE),
        ("TOUCH touch-1 touch-2", b":2\r\n"),
        ("TOUCH touch-1 touch-none touch-2", b":2\r\n"),
        ("TOUCH touch-1 touch-1 touch-1", b":3\r\n"),
        ("TOUCH touch-none touch-none", ZERO),
        ("touch touch-2 touch-1 touch-2", b":3\r\n"),
        ("EXPIRETIME touch-1", NO_EXPIRY),
        ("EXPIRETIME touch-2", b":5000000000\r\n"),
        ("GET touch-1", b"$5\r\nvalue\r\n"),
        ("EXISTS touch-none", ZERO),
    ]);
}

#[test]
fn touch_many_keys() {
    on_connection(|connection| {
        let mut line = "TOUCH".to_string();
        for number in 0..MANY {
            if number % 4 == 0 {
                run(connection, &format!("SET many-{number} value"), OK);
            }
            line += &format!(" many-{number}");
        }
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        let reply = format!(":{}\r\n", MANY / 4);
        exchange(connection, &request(&words), reply.as_bytes());
    });
}
