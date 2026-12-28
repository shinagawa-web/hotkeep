use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    request, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const FIVE: &[u8] = b":5\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const EMPTY: &[u8] = b"$0\r\n\r\n";
const HELLO: &[u8] = b"$5\r\nhello\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TOO_LONG: &[u8] = b"-ERR string exceeds maximum allowed size (proto-max-bulk-len)\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const LARGE: usize = 300_000;
const CLIENTS: usize = 4;
const APPENDS: usize = 500;

fn expired(connection: &mut Connection, key: &str) {
    let later = format!("{key}-later");
    run(connection, &format!("SET {key} old PX 1"), OK);
    run(connection, &format!("SET {later} old PX 5"), OK);
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", later.as_bytes()]));
        if connection.receive_exactly(ZERO.len()) == ZERO {
            break;
        }
        assert!(Instant::now() < deadline, "{later} does not expire");
        sleep(Duration::from_millis(1));
    }
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

#[test]
fn append_to_a_missing_and_a_present_key() {
    check(&[
        ("APPEND append he", b":2\r\n"),
        ("GET append", b"$2\r\nhe\r\n"),
        ("TTL append", NO_EXPIRY),
        ("append append llo", FIVE),
        ("GET append", HELLO),
        ("TYPE append", b"+string\r\n"),
    ]);
}

#[test]
fn append_an_empty_value() {
    check(&[
        ("APPEND append-empty ", ZERO),
        ("EXISTS append-empty", ONE),
        ("GET append-empty", EMPTY),
        ("APPEND append-empty hello", FIVE),
        ("APPEND append-empty ", FIVE),
        ("GET append-empty", HELLO),
    ]);
}

#[test]
fn append_to_numbers() {
    check(&[
        ("SET append-number 12", OK),
        ("APPEND append-number 3", b":3\r\n"),
        ("INCR append-number", b":124\r\n"),
        ("APPEND append-number 0", b":4\r\n"),
        ("INCRBY append-number 5", b":1245\r\n"),
        ("APPEND append-number x", FIVE),
        ("INCR append-number", NOT_A_NUMBER),
        ("GET append-number", b"$5\r\n1245x\r\n"),
    ]);
}

#[test]
fn append_binary_bytes() {
    let every = every_byte();
    let append = request(&[b"APPEND", &every, &every]);
    on_connection(|connection| {
        exchange(connection, &append, b":256\r\n");
        exchange(connection, &append, b":512\r\n");
        get(connection, &every, &bulk(&every.repeat(2)));
    });
}

#[test]
fn append_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET append-expiry he EX 5000", OK);
        run(connection, "APPEND append-expiry llo", FIVE);
        run(connection, "GET append-expiry", HELLO);
        expect_seconds_left(connection, "append-expiry", 5000);
    });
}

#[test]
fn append_to_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "append-expired");
        run(connection, "APPEND append-expired hello", FIVE);
        run(connection, "GET append-expired", HELLO);
        run(connection, "TTL append-expired", NO_EXPIRY);
    });
}

#[test]
fn append_to_a_large_value() {
    let large = vec![b'v'; LARGE];
    let append = request(&[b"APPEND", b"append-large", &large]);
    on_connection(|connection| {
        for count in 1..=3 {
            exchange(connection, &append, &number(count * LARGE));
        }
        get(connection, b"append-large", &bulk(&large.repeat(3)));
    });
}

#[test]
fn append_by_several_clients_at_once() {
    scope(|scope| {
        for client in 0..CLIENTS {
            scope.spawn(move || {
                let append = format!("APPEND append-clients {client}");
                let words: Vec<_> = append.split(' ').map(str::as_bytes).collect();
                on_connection(|connection| {
                    let mut last = 0;
                    for _ in 0..APPENDS {
                        connection.send(&request(&words));
                        let mut reply = Vec::new();
                        while !reply.ends_with(b"\r\n") {
                            reply.extend(connection.receive_exactly(1));
                        }
                        let text = String::from_utf8_lossy(&reply);
                        let length = text.trim_start_matches(':').trim_end().parse().unwrap();
                        assert!(last < length, "{length} follows {last}");
                        last = length;
                    }
                });
            });
        }
    });
    on_connection(|connection| {
        let length = CLIENTS * APPENDS;
        run(connection, "STRLEN append-clients", &number(length));
        run(connection, "GET append-clients", b"$2000\r\n");
        let value = connection.receive_exactly(length);
        connection.expect_reply(b"\r\n");
        for client in 0..CLIENTS {
            let digit = client.to_string().as_bytes()[0];
            let count = value.iter().filter(|byte| **byte == digit).count();
            assert_eq!(count, APPENDS);
        }
    });
}

#[test]
fn strlen() {
    let every = every_byte();
    on_connection(|connection| {
        run(connection, "STRLEN strlen", ZERO);
        run(connection, "EXISTS strlen", ZERO);
        for (value, length) in [
            (b"".as_slice(), 0),
            (b"hello", 5),
            (b"12345", 5),
            (b"-5", 2),
            (b"-9223372036854775808", 20),
            (b"007", 3),
            ("é".as_bytes(), 2),
            (&every, 256),
            (&vec![b'v'; LARGE], LARGE),
        ] {
            set(connection, b"strlen", value);
            run(connection, "STRLEN strlen", &number(length));
        }
    });
}

#[test]
fn strlen_follows_the_changes_of_a_number() {
    check(&[
        ("SET strlen-number 99", OK),
        ("INCR strlen-number", b":100\r\n"),
        ("STRLEN strlen-number", b":3\r\n"),
        ("DECRBY strlen-number 200", b":-100\r\n"),
        ("strlen strlen-number", b":4\r\n"),
    ]);
}

#[test]
fn parts_of_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "part-expired");
        run(connection, "STRLEN part-expired", ZERO);
        expired(connection, "part-expired-2");
        run(connection, "GETRANGE part-expired-2 0 -1", EMPTY);
    });
}

#[test]
fn reading_parts_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET part-expiry hello EX 5000", OK);
        run(connection, "STRLEN part-expiry", FIVE);
        run(connection, "GETRANGE part-expiry 0 -1", HELLO);
        expect_seconds_left(connection, "part-expiry", 5000);
    });
}

#[test]
fn getrange_positions() {
    on_connection(|connection| {
        run(connection, "SET range hello", OK);
        for (positions, part) in [
            ("0 0", "h"),
            ("0 4", "hello"),
            ("1 3", "ell"),
            ("4 4", "o"),
            ("0 -1", "hello"),
            ("-1 -1", "o"),
            ("-3 -2", "ll"),
            ("-5 -5", "h"),
            ("1 -2", "ell"),
            ("-4 2", "el"),
            ("3 1", ""),
            ("-2 -4", ""),
            ("-1 0", ""),
            ("4 100", "o"),
            ("5 5", ""),
            ("5 100", ""),
            ("9 20", ""),
            ("-100 1", "he"),
            ("-100 100", "hello"),
            ("-100 -4", "he"),
            ("0 9223372036854775807", "hello"),
            ("-9223372036854775808 9223372036854775807", "hello"),
            ("9223372036854775807 9223372036854775807", ""),
            ("9223372036854775807 -9223372036854775808", ""),
        ] {
            println!("{positions}");
            let line = format!("GETRANGE range {positions}");
            run(connection, &line, &bulk(part.as_bytes()));
        }
        run(connection, "getrange range 0 1", b"$2\r\nhe\r\n");
        run(connection, "GET range", HELLO);
    });
}

#[test]
fn getrange_that_ends_before_the_first_byte() {
    check(&[
        ("SET range-before hello", OK),
        ("GETRANGE range-before 0 -5", b"$1\r\nh\r\n"),
        ("GETRANGE range-before 0 -6", b"$1\r\nh\r\n"),
        ("GETRANGE range-before 0 -100", b"$1\r\nh\r\n"),
        ("GETRANGE range-before -100 -90", b"$1\r\nh\r\n"),
        ("GETRANGE range-before -90 -100", EMPTY),
        ("GETRANGE range-before 1 -100", EMPTY),
    ]);
}

#[test]
fn getrange_of_missing_and_empty_values() {
    check(&[
        ("GETRANGE range-missing 0 -1", EMPTY),
        ("GETRANGE range-missing 5 1", EMPTY),
        ("EXISTS range-missing", ZERO),
        ("SET range-empty ", OK),
        ("GETRANGE range-empty 0 -1", EMPTY),
        ("GETRANGE range-empty 0 0", EMPTY),
        ("GETRANGE range-empty -5 5", EMPTY),
    ]);
}

#[test]
fn getrange_of_numbers() {
    check(&[
        ("SET range-number -12345", OK),
        ("GETRANGE range-number 0 1", b"$2\r\n-1\r\n"),
        ("GETRANGE range-number -2 -1", b"$2\r\n45\r\n"),
        ("DECR range-number", b":-12346\r\n"),
        ("GETRANGE range-number 4 10", b"$2\r\n46\r\n"),
    ]);
}

#[test]
fn getrange_of_binary_and_large_values() {
    let every = every_byte();
    let large = every.repeat(1000);
    on_connection(|connection| {
        set(connection, b"range-binary", &every);
        run(
            connection,
            "GETRANGE range-binary 0 13",
            &bulk(&every[..14]),
        );
        run(
            connection,
            "GETRANGE range-binary 128 -1",
            &bulk(&every[128..]),
        );
        set(connection, b"range-large", &large);
        run(
            connection,
            "GETRANGE range-large 1000 200000",
            &bulk(&large[1000..=200_000]),
        );
        run(connection, "GETRANGE range-large 0 -1", &bulk(&large));
    });
}

#[test]
fn setrange_inside_a_value() {
    check(&[
        ("SET put hello", OK),
        ("SETRANGE put 0 J", FIVE),
        ("GET put", b"$5\r\nJello\r\n"),
        ("setrange put 1 am", FIVE),
        ("GET put", b"$5\r\nJamlo\r\n"),
        ("SETRANGE put 4 es", b":6\r\n"),
        ("GET put", b"$6\r\nJamles\r\n"),
        ("SETRANGE put 6 !", b":7\r\n"),
        ("GET put", b"$7\r\nJamles!\r\n"),
        ("SETRANGE put 0 a-longer-value", b":14\r\n"),
        ("GET put", b"$14\r\na-longer-value\r\n"),
    ]);
}

#[test]
fn setrange_fills_a_gap_with_zero_bytes() {
    check(&[
        ("SET put-gap hello", OK),
        ("SETRANGE put-gap 7 z", b":8\r\n"),
        ("GET put-gap", b"$8\r\nhello\0\0z\r\n"),
        ("SETRANGE put-gap-2 3 ab", FIVE),
        ("GET put-gap-2", b"$5\r\n\0\0\0ab\r\n"),
        ("SET put-gap-3 ", OK),
        ("SETRANGE put-gap-3 1 a", b":2\r\n"),
        ("GET put-gap-3", b"$2\r\n\0a\r\n"),
    ]);
}

#[test]
fn setrange_fills_a_large_gap() {
    let mut value = vec![0; LARGE];
    value.extend(b"end");
    on_connection(|connection| {
        let line = format!("SETRANGE put-large {LARGE} end");
        run(connection, &line, &number(LARGE + 3));
        run(connection, "GET put-large", &bulk(&value));
    });
}

#[test]
fn setrange_on_a_missing_key() {
    check(&[
        ("SETRANGE put-missing 0 hello", FIVE),
        ("GET put-missing", HELLO),
        ("TTL put-missing", NO_EXPIRY),
        ("TYPE put-missing", b"+string\r\n"),
    ]);
}

#[test]
fn setrange_with_an_empty_value() {
    check(&[
        ("SETRANGE put-empty 0 ", ZERO),
        ("SETRANGE put-empty 5 ", ZERO),
        ("SETRANGE put-empty 536870912 ", ZERO),
        ("EXISTS put-empty", ZERO),
        ("SET put-empty hello", OK),
        ("SETRANGE put-empty 0 ", FIVE),
        ("SETRANGE put-empty 50 ", FIVE),
        ("SETRANGE put-empty 536870912 ", FIVE),
        ("SETRANGE put-empty 9223372036854775807 ", FIVE),
        ("GET put-empty", HELLO),
    ]);
}

#[test]
fn setrange_on_numbers() {
    check(&[
        ("SET put-number 12345", OK),
        ("SETRANGE put-number 1 99", FIVE),
        ("INCR put-number", b":19946\r\n"),
        ("SETRANGE put-number 5 0", b":6\r\n"),
        ("INCR put-number", b":199461\r\n"),
        ("SETRANGE put-number 2 x", b":6\r\n"),
        ("INCR put-number", NOT_A_NUMBER),
        ("GET put-number", b"$6\r\n19x461\r\n"),
    ]);
}

#[test]
fn setrange_with_binary_bytes() {
    let every = every_byte();
    on_connection(|connection| {
        let line = request(&[b"SETRANGE", b"put-binary", b"2", &every]);
        exchange(connection, &line, b":258\r\n");
        get(
            connection,
            b"put-binary",
            &bulk(&[b"\0\0", &every[..]].concat()),
        );
    });
}

#[test]
fn setrange_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET put-expiry jello EX 5000", OK);
        run(connection, "SETRANGE put-expiry 0 h", FIVE);
        run(connection, "SETRANGE put-expiry 0 ", FIVE);
        run(connection, "GET put-expiry", HELLO);
        expect_seconds_left(connection, "put-expiry", 5000);
    });
}

#[test]
fn setrange_on_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "put-expired");
        run(connection, "SETRANGE put-expired 1 ab", b":3\r\n");
        run(connection, "GET put-expired", b"$3\r\n\0ab\r\n");
        run(connection, "TTL put-expired", NO_EXPIRY);
        expired(connection, "put-expired-2");
        run(connection, "SETRANGE put-expired-2 1 ", ZERO);
        run(connection, "GET put-expired-2", MISSING);
    });
}

#[test]
fn setrange_beyond_the_largest_size() {
    on_connection(|connection| {
        run(connection, "SET put-too-long hello EX 5000", OK);
        for position in [
            "536870911 ab",
            "536870912 a",
            "536870913 a",
            "4294967296 a",
            "9223372036854775807 a",
        ] {
            for key in ["put-too-long", "put-too-long-missing"] {
                run(connection, &format!("SETRANGE {key} {position}"), TOO_LONG);
            }
        }
        run(connection, "GET put-too-long", HELLO);
        expect_seconds_left(connection, "put-too-long", 5000);
        run(connection, "EXISTS put-too-long-missing", ZERO);
    });
}
