use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    request, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const NULL: &[u8] = b"_\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const OTHER: &[u8] = b"$5\r\nother\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_FINITE: &[u8] = b"-ERR increment would produce NaN or Infinity\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const LARGE: usize = 300_000;
const CLIENTS: usize = 4;
const RACES: usize = 200;
const KEYS: usize = 8;
const WRITES: usize = 1000;
const WRITERS: usize = 2;
const READERS: usize = 2;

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

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn in_5000_seconds() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + Duration::from_secs(5000)
}

fn check_sum(connection: &mut Connection, key: &str, start: &str, change: &str, sum: &str) {
    println!("{start} and {change}");
    let sum = bulk(sum.as_bytes());
    run(connection, &format!("SET {key} {start}"), OK);
    run(connection, &format!("INCRBYFLOAT {key} {change}"), &sum);
    run(connection, &format!("GET {key}"), &sum);
}

#[test]
fn getex_without_options() {
    on_connection(|connection| {
        run(connection, "SET getex value", OK);
        run(connection, "GETEX getex", VALUE);
        run(connection, "TTL getex", NO_EXPIRY);
        run(connection, "SET getex other EX 5000", OK);
        run(connection, "getex getex", OTHER);
        expect_seconds_left(connection, "getex", 5000);
        run(connection, "GET getex", OTHER);
    });
}

#[test]
fn getex_with_each_time() {
    let end = in_5000_seconds();
    let options = [
        "EX 5000".to_string(),
        "PX 5000000".to_string(),
        format!("EXAT {}", end.as_secs()),
        format!("PXAT {}", end.as_millis()),
        "ex 5000".to_string(),
        format!("pxAT {}", end.as_millis()),
    ];
    on_connection(|connection| {
        for option in options {
            for start in ["SET getex-time value", "SET getex-time value EX 9000"] {
                run(connection, start, OK);
                run(connection, &format!("GETEX getex-time {option}"), VALUE);
                expect_seconds_left(connection, "getex-time", 5000);
                run(connection, "GET getex-time", VALUE);
            }
        }
    });
}

#[test]
fn getex_with_persist() {
    check(&[
        ("SET getex-persist value EX 5000", OK),
        ("GETEX getex-persist PERSIST", VALUE),
        ("TTL getex-persist", NO_EXPIRY),
        ("GETEX getex-persist persist", VALUE),
        ("TTL getex-persist", NO_EXPIRY),
        ("GET getex-persist", VALUE),
    ]);
}

#[test]
fn getex_with_the_same_option_twice() {
    on_connection(|connection| {
        run(connection, "SET getex-twice value", OK);
        run(connection, "GETEX getex-twice EX 9000 EX 5000", VALUE);
        expect_seconds_left(connection, "getex-twice", 5000);
        run(connection, "GETEX getex-twice PERSIST PERSIST", VALUE);
        run(connection, "TTL getex-twice", NO_EXPIRY);
    });
}

#[test]
fn getex_on_missing_and_expired_keys() {
    on_connection(|connection| {
        expired(connection, "getex-expired");
        for key in ["getex-missing", "getex-expired"] {
            for option in ["", " EX 5000", " PX 5000", " EXAT 1", " PXAT 1", " PERSIST"] {
                run(connection, &format!("GETEX {key}{option}"), MISSING);
                run(connection, &format!("EXISTS {key}"), ZERO);
            }
        }
    });
}

#[test]
fn getex_with_a_time_that_has_passed() {
    on_connection(|connection| {
        for option in ["EXAT 1", "PXAT 1"] {
            run(connection, "SET getex-passed value EX 5000", OK);
            run(connection, &format!("GETEX getex-passed {option}"), VALUE);
            run(connection, "EXISTS getex-passed", ZERO);
        }
    });
}

#[test]
fn getex_lets_the_key_expire() {
    on_connection(|connection| {
        run(connection, "SET getex-short value", OK);
        run(connection, "GETEX getex-short PX 1", VALUE);
        wait_until_gone(connection, "getex-short");
        run(connection, "GET getex-short", MISSING);
    });
}

#[test]
fn getex_with_a_very_large_time() {
    check(&[
        ("SET getex-large value", OK),
        ("GETEX getex-large PXAT 9223372036854775807", VALUE),
        ("GET getex-large", VALUE),
        ("GETEX getex-large PERSIST", VALUE),
        ("TTL getex-large", NO_EXPIRY),
    ]);
}

#[test]
fn getex_and_getset_numbers_binary_and_large_values() {
    let every: Vec<u8> = (0..=255).collect();
    let large = vec![b'v'; LARGE];
    on_connection(|connection| {
        run(connection, "SET changed 12345", OK);
        let mut before = b"12345".as_slice();
        for value in [b"".as_slice(), &every, &large, b"7"] {
            run(connection, "GETEX changed EX 5000", &bulk(before));
            let getset = request(&[b"GETSET", b"changed", value]);
            exchange(connection, &getset, &bulk(before));
            get(connection, b"changed", &bulk(value));
            before = value;
        }
        run(connection, "INCR changed", b":8\r\n");
    });
}

#[test]
fn getset_missing_present_and_expired_keys() {
    on_connection(|connection| {
        run(connection, "GETSET getset value", MISSING);
        run(connection, "GETSET getset other", VALUE);
        run(connection, "getset getset other", OTHER);
        run(connection, "GET getset", OTHER);
        run(connection, "TTL getset", NO_EXPIRY);
        expired(connection, "getset-expired");
        run(connection, "GETSET getset-expired value", MISSING);
        run(connection, "GET getset-expired", VALUE);
        run(connection, "TTL getset-expired", NO_EXPIRY);
    });
}

#[test]
fn getset_removes_the_expiry() {
    check(&[
        ("SET getset-expiry value EX 5000", OK),
        ("GETSET getset-expiry other", VALUE),
        ("TTL getset-expiry", NO_EXPIRY),
        ("GET getset-expiry", OTHER),
    ]);
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "GETEX hello", NULL);
        run(connection, "GETSET hello value", NULL);
        run(connection, "GETEX hello EX 5000", VALUE);
        run(connection, "GETRANGE hello-missing 0 1", b"$0\r\n\r\n");
        run(connection, "MSETNX hello other", ZERO);
        run(connection, "INCRBYFLOAT hello-float 1.5", b"$3\r\n1.5\r\n");
    });
}

#[test]
fn psetex_sets_the_value_and_the_expiry() {
    on_connection(|connection| {
        for start in [
            "DEL psetex",
            "SET psetex old",
            "SET psetex old EX 9000",
            "RPUSH psetex-list a",
        ] {
            let reply = match start {
                "DEL psetex" => ZERO,
                "RPUSH psetex-list a" => ONE,
                _ => OK,
            };
            run(connection, start, reply);
            let key = start.split(' ').nth(1).unwrap();
            run(connection, &format!("PSETEX {key} 5000000 value"), OK);
            run(connection, &format!("GET {key}"), VALUE);
            expect_seconds_left(connection, key, 5000);
        }
    });
}

#[test]
fn psetex_empty_and_binary_values() {
    let every: Vec<u8> = (0..=255).collect();
    on_connection(|connection| {
        for value in [b"".as_slice(), &every] {
            let psetex = request(&[b"psetex", &every, b"5000000", value]);
            exchange(connection, &psetex, OK);
            get(connection, &every, &bulk(value));
        }
    });
}

#[test]
fn psetex_lets_the_key_expire() {
    on_connection(|connection| {
        run(connection, "PSETEX psetex-short 1 value", OK);
        wait_until_gone(connection, "psetex-short");
        run(connection, "GET psetex-short", MISSING);
    });
}

#[test]
fn msetnx_missing_keys() {
    check(&[
        ("MSETNX new-1 value", ONE),
        ("msetnx new-2 other new-3 ", ONE),
        ("GET new-1", VALUE),
        ("GET new-2", OTHER),
        ("GET new-3", b"$0\r\n\r\n"),
        ("TTL new-1", NO_EXPIRY),
    ]);
}

#[test]
fn msetnx_with_one_key_present() {
    on_connection(|connection| {
        run(connection, "SET part-2 value EX 5000", OK);
        for line in [
            "MSETNX part-1 other part-2 other part-3 other",
            "MSETNX part-2 other part-1 other",
            "MSETNX part-1 other part-3 other part-2 other",
            "MSETNX part-2 other",
        ] {
            run(connection, line, ZERO);
            run(connection, "EXISTS part-1 part-3", ZERO);
        }
        run(connection, "GET part-2", VALUE);
        expect_seconds_left(connection, "part-2", 5000);
    });
}

#[test]
fn msetnx_with_another_type_present() {
    check(&[
        ("RPUSH kind-list a", ONE),
        ("MSETNX kind value kind-list value", ZERO),
        ("EXISTS kind", ZERO),
        ("LINDEX kind-list 0", b"$1\r\na\r\n"),
    ]);
}

#[test]
fn msetnx_with_the_same_key_twice() {
    check(&[
        ("MSETNX twice value twice other", ONE),
        ("GET twice", OTHER),
        ("MSETNX twice value twice value", ZERO),
        ("GET twice", OTHER),
    ]);
}

#[test]
fn msetnx_with_an_expired_key() {
    on_connection(|connection| {
        expired(connection, "new-expired");
        run(connection, "MSETNX new-other value new-expired other", ONE);
        run(connection, "GET new-other", VALUE);
        run(connection, "GET new-expired", OTHER);
        run(connection, "TTL new-expired", NO_EXPIRY);
    });
}

#[test]
fn msetnx_by_several_clients_at_once() {
    let done: usize = scope(|scope| {
        let clients: Vec<_> = (0..CLIENTS)
            .map(|client| {
                scope.spawn(move || {
                    let mut done = 0;
                    on_connection(|connection| {
                        for race in 0..RACES {
                            let own = format!("race-{race}-{client}").into_bytes();
                            let shared = format!("race-{race}").into_bytes();
                            let words = [b"MSETNX", &own[..], b"value", &shared, &own];
                            connection.send(&request(&words));
                            if connection.receive_exactly(ONE.len()) == ONE {
                                get(connection, &shared, &bulk(&own));
                                get(connection, &own, VALUE);
                                done += 1;
                            } else {
                                get(connection, &own, MISSING);
                            }
                        }
                    });
                    done
                })
            })
            .collect();
        clients
            .into_iter()
            .map(|client| client.join().unwrap())
            .sum()
    });
    assert_eq!(done, RACES);
}

#[test]
fn msetnx_is_applied_as_a_whole() {
    let keys: Vec<_> = (0..KEYS).map(|key| format!("whole-{key}")).collect();
    let words = |command: &str, value: &str| {
        let keys: String = keys.iter().map(|key| format!(" {key}{value}")).collect();
        format!("{command}{keys}")
    };
    let (msetnx, del, exists) = (
        words("MSETNX", " value"),
        words("DEL", ""),
        words("EXISTS", ""),
    );
    let writing = AtomicUsize::new(WRITERS);
    scope(|scope| {
        for _ in 0..WRITERS {
            scope.spawn(|| {
                on_connection(|connection| {
                    for _ in 0..WRITES {
                        for line in [&msetnx, &del] {
                            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
                            connection.send(&request(&words));
                            connection.receive_exactly(ONE.len());
                        }
                    }
                    writing.fetch_sub(1, Ordering::Relaxed);
                });
            });
        }
        for _ in 0..READERS {
            scope.spawn(|| {
                on_connection(|connection| {
                    for _ in 0..WRITES {
                        run(connection, "MULTI", OK);
                        run(connection, &exists, QUEUED);
                        run(connection, "EXEC", b"*1\r\n");
                        let count = connection.receive_exactly(ONE.len());
                        assert!(
                            count == ZERO || count == format!(":{KEYS}\r\n").as_bytes(),
                            "only a part of the keys was set: {}",
                            count.escape_ascii()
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
fn incrbyfloat_whole_numbers() {
    on_connection(|connection| {
        for (start, change, sum) in [
            ("10", "5", "15"),
            ("10", "-15", "-5"),
            ("3", "-3", "0"),
            ("0", "0", "0"),
            ("0", "-0", "0"),
            ("0", "+5", "5"),
            ("007", "1", "8"),
            ("0", "007", "7"),
        ] {
            check_sum(connection, "whole-numbers", start, change, sum);
        }
    });
}

#[test]
fn incrbyfloat_fractions() {
    on_connection(|connection| {
        for (start, change, sum) in [
            ("10.5", "0.1", "10.6"),
            ("0", "3.14", "3.14"),
            ("1.5", "2.25", "3.75"),
            ("0.5", "-1", "-0.5"),
            ("0", "-0.001", "-0.001"),
            ("0", ".5", "0.5"),
            ("-.5", "1", "0.5"),
            ("0", "5.", "5"),
        ] {
            check_sum(connection, "fractions", start, change, sum);
        }
    });
}

#[test]
fn incrbyfloat_results_that_end_in_zeroes() {
    on_connection(|connection| {
        for (start, change, sum) in [
            ("1.5", "1.5", "3"),
            ("1.25", "0.25", "1.5"),
            ("-1.5", "1.5", "0"),
            ("0", "1.10", "1.1"),
            ("0", "0.5000", "0.5"),
            ("0", "1000.000", "1000"),
            ("100.125", "0.875", "101"),
            ("99.5", "0.5", "100"),
        ] {
            check_sum(connection, "zeroes", start, change, sum);
        }
    });
}

#[test]
fn incrbyfloat_exponents() {
    on_connection(|connection| {
        for (start, change, sum) in [
            ("5e3", "200", "5200"),
            ("5.0e3", "2.5e2", "5250"),
            ("1e-3", "0", "0.001"),
            ("0", "1E2", "100"),
            ("0", "1e+2", "100"),
            ("0", "-1e2", "-100"),
            ("3.0", "1.0e0", "4"),
        ] {
            check_sum(connection, "exponents", start, change, sum);
        }
    });
}

#[test]
fn incrbyfloat_large_and_small_numbers() {
    on_connection(|connection| {
        for (start, change, sum) in [
            ("0", "1e17", "100000000000000000"),
            ("0", "1e20", "100000000000000000000"),
            ("0", "-1e22", "-10000000000000000000000"),
            ("9007199254740991", "1", "9007199254740992"),
            ("0", "1e-10", "0.0000000001"),
            ("0", "-1e-17", "-0.00000000000000001"),
        ] {
            check_sum(connection, "large-and-small", start, change, sum);
        }
    });
}

#[test]
fn incrbyfloat_numbers_without_an_end() {
    on_connection(|connection| {
        run(connection, "SET endless 1.5", OK);
        for change in ["inf", "-inf", "+inf", "INF", "infinity"] {
            run(
                connection,
                &format!("INCRBYFLOAT endless {change}"),
                NOT_FINITE,
            );
        }
        for change in ["nan", "-nan", "NaN"] {
            run(
                connection,
                &format!("INCRBYFLOAT endless {change}"),
                NO_FLOAT,
            );
        }
        run(connection, "GET endless", b"$3\r\n1.5\r\n");
        run(connection, "INCRBYFLOAT endless-missing inf", NOT_FINITE);
        run(connection, "EXISTS endless-missing", ZERO);
        for (start, error) in [("inf", NOT_FINITE), ("-inf", NOT_FINITE), ("nan", NO_FLOAT)] {
            run(connection, &format!("SET endless {start}"), OK);
            run(connection, "INCRBYFLOAT endless 1", error);
            run(connection, "GET endless", &bulk(start.as_bytes()));
        }
    });
}

#[test]
fn incrbyfloat_values_that_are_no_numbers() {
    let texts: [&[u8]; 12] = [
        b"", b"x", b" 1", b"1 ", b"1\0", b"1e", b"e1", b"1.2.3", b"1,5", b"--5", b"1_000", b"1x",
    ];
    on_connection(|connection| {
        for text in texts {
            println!("{}", text.escape_ascii());
            set(connection, b"text", text);
            run(connection, "INCRBYFLOAT text 1", NO_FLOAT);
            get(connection, b"text", &bulk(text));
            let change = request(&[b"INCRBYFLOAT", b"text-missing", text]);
            exchange(connection, &change, NO_FLOAT);
        }
        run(connection, "EXISTS text-missing", ZERO);
    });
}

#[test]
fn incrbyfloat_missing_and_expired_keys() {
    on_connection(|connection| {
        run(connection, "INCRBYFLOAT float-missing 0", b"$1\r\n0\r\n");
        run(connection, "GET float-missing", b"$1\r\n0\r\n");
        run(connection, "TTL float-missing", NO_EXPIRY);
        expired(connection, "float-expired");
        run(
            connection,
            "incrbyfloat float-expired 1.5",
            b"$3\r\n1.5\r\n",
        );
        run(connection, "TTL float-expired", NO_EXPIRY);
    });
}

#[test]
fn incrbyfloat_and_the_other_commands_for_numbers() {
    check(&[
        ("INCR float-mixed", ONE),
        ("INCRBYFLOAT float-mixed 0.5", b"$3\r\n1.5\r\n"),
        (
            "INCR float-mixed",
            b"-ERR value is not an integer or out of range\r\n",
        ),
        ("INCRBYFLOAT float-mixed 0.5", b"$1\r\n2\r\n"),
        ("INCR float-mixed", b":3\r\n"),
        ("STRLEN float-mixed", ONE),
        ("APPEND float-mixed .5", b":3\r\n"),
        ("INCRBYFLOAT float-mixed 1", b"$3\r\n4.5\r\n"),
    ]);
}

#[test]
fn incrbyfloat_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET float-expiry 5 EX 5000", OK);
        run(connection, "INCRBYFLOAT float-expiry 0.5", b"$3\r\n5.5\r\n");
        expect_seconds_left(connection, "float-expiry", 5000);
    });
}
