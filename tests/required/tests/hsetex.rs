use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, OK, bulk, check, exchange, expect_seconds_left, hgetall, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const NO_EXPIRY: &[u8] = b"*1\r\n:-1\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const COUNT: &[u8] =
    b"-ERR numfields should be greater than 0 and match the provided number of fields\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'hsetex' command\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'hsetex' command\r\n";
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

fn check_watched(steps: &[(&str, &[u8], bool)]) {
    on_connections(2, |connections| {
        for (line, reply, changes) in steps {
            println!("{line}");
            let key = line.split(' ').nth(1).unwrap();
            run(&mut connections[0], &format!("WATCH {key}"), OK);
            run(&mut connections[1], line, reply);
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            let result = if *changes { NOT_RUN } else { RUN };
            run(&mut connections[0], "EXEC", result);
        }
    });
}

fn seconds_from_now(seconds: u64) -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs() + seconds
}

fn expect_time_left(connection: &mut Connection, key: &str, field: &str) {
    let line = format!("HTTL {key} FIELDS 1 {field}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_reply(b"*1\r\n:");
    let reply = connection.receive_exactly(b"5000\r\n".len());
    let text = String::from_utf8_lossy(&reply);
    let seconds = text.trim_end().parse();
    assert!(
        seconds.is_ok_and(|seconds: u64| (4000..=5000).contains(&seconds)),
        "expected at most 5000 seconds left for {field}, received {text:?}"
    );
}

fn wait_until_expired(connection: &mut Connection, key: &str, field: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let words = request(&[b"HEXISTS", key.as_bytes(), field.as_bytes()]);
    loop {
        connection.send(&words);
        if connection.receive_exactly(ZERO.len()) == ZERO {
            break;
        }
        assert!(Instant::now() < deadline, "{field} does not expire");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn without_options() {
    on_connection(|connection| {
        run(connection, "HSETEX plain FIELDS 2 a 1 b 2", ONE);
        run(connection, "HSETEX plain EX 5000 FIELDS 2 a 1 b 2", ONE);
        run(connection, "hsetex plain fields 2 c 3 a 4", ONE);
        run(connection, "HTTL plain FIELDS 1 a", NO_EXPIRY);
        run(connection, "HTTL plain FIELDS 1 c", NO_EXPIRY);
        expect_time_left(connection, "plain", "b");
        let fields = [("a", "4"), ("b", "2"), ("c", "3")];
        hgetall(connection, b"plain", &fields);
        run(connection, "TYPE plain", b"+hash\r\n");
    });
}

#[test]
fn with_each_time() {
    let end = seconds_from_now(5000);
    on_connection(|connection| {
        for option in [
            "EX 5000".to_string(),
            "PX 5000000".to_string(),
            format!("EXAT {end}"),
            format!("PXAT {end}000"),
            "ex 5000".to_string(),
            "px 5000000".to_string(),
            format!("exat {end}"),
            format!("pxat {end}000"),
            "EX 9000 EX 5000".to_string(),
        ] {
            println!("{option}");
            run(connection, "HSETEX time FIELDS 2 a old c 3", ONE);
            let line = format!("HSETEX time {option} FIELDS 2 a 1 b 2");
            run(connection, &line, ONE);
            expect_time_left(connection, "time", "a");
            expect_time_left(connection, "time", "b");
            run(connection, "HTTL time FIELDS 1 c", NO_EXPIRY);
            let fields = [("a", "1"), ("b", "2"), ("c", "3")];
            hgetall(connection, b"time", &fields);
            run(connection, "HDEL time b", ONE);
        }
        run(connection, "TTL time", b":-1\r\n");
    });
}

#[test]
fn exact_times() {
    let end = seconds_from_now(5000);
    on_connection(|connection| {
        for (option, time) in [
            (format!("EXAT {end}"), format!("{end}000")),
            (format!("PXAT {end}123"), format!("{end}123")),
            (
                "PXAT 9223372036854775807".to_string(),
                "9223372036854775807".to_string(),
            ),
        ] {
            let line = format!("HSETEX exact {option} FIELDS 1 a 1");
            run(connection, &line, ONE);
            let reply = format!("*1\r\n:{time}\r\n");
            let line = "HPEXPIRETIME exact FIELDS 1 a";
            run(connection, line, reply.as_bytes());
        }
    });
}

#[test]
fn with_keepttl() {
    on_connection(|connection| {
        run(connection, "HSETEX keep EX 5000 FIELDS 1 a 1", ONE);
        run(connection, "HSETEX keep FIELDS 1 b 2", ONE);
        run(connection, "HSETEX keep KEEPTTL FIELDS 3 a 3 b 4 c 5", ONE);
        run(connection, "HSETEX keep keepttl KEEPTTL FIELDS 1 a 6", ONE);
        expect_time_left(connection, "keep", "a");
        let reply = b"*2\r\n:-1\r\n:-1\r\n";
        run(connection, "HTTL keep FIELDS 2 b c", reply);
        let fields = [("a", "6"), ("b", "4"), ("c", "5")];
        hgetall(connection, b"keep", &fields);
    });
}

#[test]
fn hset_removes_the_time() {
    on_connection(|connection| {
        run(connection, "HSETEX hset EX 5000 FIELDS 2 a 1 b 2", ONE);
        run(connection, "HSET hset a 3", ZERO);
        run(connection, "HTTL hset FIELDS 1 a", NO_EXPIRY);
        expect_time_left(connection, "hset", "b");
    });
}

#[test]
fn only_when_all_fields_are_missing() {
    on_connection(|connection| {
        run(connection, "HSETEX fnx FNX FIELDS 2 a 1 b 2", ONE);
        run(connection, "HSETEX fnx FNX FIELDS 2 c 3 a 4", ZERO);
        run(connection, "HSETEX fnx FNX FIELDS 2 a 4 c 3", ZERO);
        run(connection, "HSETEX fnx EX 5000 fnx FIELDS 1 b 4", ZERO);
        run(connection, "HSETEX fnx FNX EXAT 1 FIELDS 1 b 4", ZERO);
        run(connection, "HTTL fnx FIELDS 1 b", NO_EXPIRY);
        hgetall(connection, b"fnx", &[("a", "1"), ("b", "2")]);
        run(connection, "HSETEX fnx FNX fnx EX 5000 FIELDS 1 c 3", ONE);
        expect_time_left(connection, "fnx", "c");
        let fields = [("a", "1"), ("b", "2"), ("c", "3")];
        hgetall(connection, b"fnx", &fields);
    });
}

#[test]
fn only_when_all_fields_are_there() {
    on_connection(|connection| {
        run(connection, "HSETEX fxx FXX FIELDS 1 a 1", ZERO);
        run(connection, "EXISTS fxx", ZERO);
        run(connection, "HSETEX fxx FIELDS 2 a 1 b 2", ONE);
        run(connection, "HSETEX fxx FXX FIELDS 2 a 3 c 4", ZERO);
        run(connection, "HSETEX fxx FXX FIELDS 2 c 4 a 3", ZERO);
        run(connection, "HSETEX fxx fxx EX 5000 FIELDS 2 a 3 c 4", ZERO);
        run(connection, "HTTL fxx FIELDS 1 a", NO_EXPIRY);
        hgetall(connection, b"fxx", &[("a", "1"), ("b", "2")]);
        run(connection, "HSETEX fxx EX 5000 FXX FIELDS 2 b 3 a 4", ONE);
        expect_time_left(connection, "fxx", "a");
        run(connection, "HSETEX fxx FXX KEEPTTL FIELDS 1 a 5", ONE);
        expect_time_left(connection, "fxx", "a");
        hgetall(connection, b"fxx", &[("a", "5"), ("b", "3")]);
    });
}

#[test]
fn only_when_the_key_is_missing_or_there() {
    on_connection(|connection| {
        run(connection, "HSETEX nx XX FIELDS 1 a 1", ZERO);
        run(connection, "HSETEX nx xx FNX FIELDS 1 a 1", ZERO);
        run(connection, "HSETEX nx NX FXX FIELDS 1 a 1", ZERO);
        run(connection, "EXISTS nx", ZERO);
        run(connection, "HSETEX nx NX FNX EX 5000 FIELDS 1 a 1", ONE);
        expect_time_left(connection, "nx", "a");
        run(connection, "HSETEX nx NX FIELDS 1 b 2", ZERO);
        run(connection, "HSETEX nx nx NX FIELDS 1 a 2", ZERO);
        run(connection, "HSETEX nx NX FXX FIELDS 1 a 2", ZERO);
        run(connection, "HSETEX nx XX FXX FIELDS 1 b 2", ZERO);
        hgetall(connection, b"nx", &[("a", "1")]);
        run(connection, "HSETEX nx XX FIELDS 1 b 2", ONE);
        run(connection, "HSETEX nx XX FNX FIELDS 1 c 3", ONE);
        run(connection, "HSETEX nx XX FXX KEEPTTL FIELDS 1 a 4", ONE);
        expect_time_left(connection, "nx", "a");
        let fields = [("a", "4"), ("b", "2"), ("c", "3")];
        hgetall(connection, b"nx", &fields);
    });
}

#[test]
fn the_same_field_twice() {
    on_connection(|connection| {
        run(connection, "HSETEX twice FIELDS 2 a 1 a 2", ONE);
        run(connection, "HSETEX twice FNX FIELDS 2 b 1 b 2", ONE);
        hgetall(connection, b"twice", &[("a", "2"), ("b", "2")]);
        let line = "HSETEX twice FXX EX 5000 FIELDS 2 b 3 b 4";
        run(connection, line, ONE);
        expect_time_left(connection, "twice", "b");
        run(connection, "HSETEX twice KEEPTTL FIELDS 2 b 5 b 6", ONE);
        expect_time_left(connection, "twice", "b");
        hgetall(connection, b"twice", &[("a", "2"), ("b", "6")]);
        run(connection, "HSETEX twice EXAT 1 FIELDS 2 b 7 b 8", ONE);
        hgetall(connection, b"twice", &[("a", "2")]);
    });
}

#[test]
fn time_in_the_past() {
    on_connection(|connection| {
        for option in ["EX 0", "PX 0", "EXAT 0", "EXAT 1", "PXAT 0", "PXAT 1"] {
            println!("{option}");
            let line = format!("HSETEX past {option} FIELDS 1 a 1");
            run(connection, &line, ONE);
            run(connection, "EXISTS past", ZERO);
            run(connection, "HSETEX past FIELDS 2 a 1 b 2", ONE);
            let line = format!("HSETEX past {option} FIELDS 2 a 3 c 4");
            run(connection, &line, ONE);
            run(connection, "HEXISTS past a", ZERO);
            hgetall(connection, b"past", &[("b", "2")]);
            let line = format!("HSETEX past FXX {option} FIELDS 1 b 3");
            run(connection, &line, ONE);
            run(connection, "EXISTS past", ZERO);
            run(connection, &line, ZERO);
        }
    });
}

#[test]
fn expired_fields_are_missing() {
    on_connection(|connection| {
        run(connection, "HSETEX expired FIELDS 1 b 2", ONE);
        run(connection, "HSETEX expired PX 1 FIELDS 2 a 1 c 3", ONE);
        wait_until_expired(connection, "expired", "a");
        wait_until_expired(connection, "expired", "c");
        run(connection, "HSETEX expired FXX FIELDS 1 a 4", ZERO);
        hgetall(connection, b"expired", &[("b", "2")]);
        run(connection, "HSETEX expired FNX FIELDS 1 a 4", ONE);
        run(connection, "HTTL expired FIELDS 1 a", NO_EXPIRY);
        run(connection, "HSETEX expired KEEPTTL FIELDS 1 c 5", ONE);
        run(connection, "HTTL expired FIELDS 1 c", NO_EXPIRY);
        let fields = [("a", "4"), ("b", "2"), ("c", "5")];
        hgetall(connection, b"expired", &fields);
    });
}

#[test]
fn time_of_the_key_stays() {
    on_connection(|connection| {
        run(connection, "HSET key-time a 1", ONE);
        run(connection, "EXPIRE key-time 5000", ONE);
        for option in ["EX 100", "KEEPTTL", "XX", "EXAT 1"] {
            let line = format!("HSETEX key-time {option} FIELDS 1 b 2");
            run(connection, &line, ONE);
            expect_seconds_left(connection, "key-time", 5000);
        }
    });
}

#[test]
fn bytes_and_option_names() {
    let key = b"bytes\xff";
    on_connection(|connection| {
        let words: [&[u8]; 10] = [
            b"HSETEX",
            key,
            b"EX",
            b"5000",
            b"FIELDS",
            b"2",
            b"\x00\xff",
            b"\r\n\xfe",
            b"",
            b"",
        ];
        exchange(connection, &request(&words), ONE);
        let fields: [(&[u8], &[u8]); 2] = [(b"\x00\xff", b"\r\n\xfe"), (b"", b"")];
        hgetall(connection, key, &fields);
        let line = "HSETEX names EX 5000 FIELDS 3 FNX XX EX 7 FIELDS 1";
        run(connection, line, ONE);
        expect_time_left(connection, "names", "EX");
        let fields = [("FNX", "XX"), ("EX", "7"), ("FIELDS", "1")];
        hgetall(connection, b"names", &fields);
    });
}

#[test]
fn large_hashes() {
    let fields: Vec<_> = (0..1000)
        .map(|number| (format!("field-{number}"), "v".repeat(number)))
        .collect();
    let mut words: Vec<&[u8]> = vec![b"HSETEX", b"large", b"EX", b"5000", b"FIELDS", b"1000"];
    words.extend(
        fields
            .iter()
            .flat_map(|(field, value)| [field.as_bytes(), value.as_bytes()]),
    );
    on_connection(|connection| {
        exchange(connection, &request(&words), ONE);
        hgetall(connection, b"large", &fields);
        expect_time_left(connection, "large", "field-0");
        expect_time_left(connection, "large", "field-999");
    });
}

#[test]
fn wrong_types() {
    check(&[
        ("SET text value", OK),
        ("RPUSH list value", ONE),
        ("HSETEX text FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX list EX 5000 FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX text NX FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX text XX FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX text FXX FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX text EX x FIELDS 1 a 1", WRONG_TYPE),
        ("HSETEX text EX -1 FIELDS 1 a 1", WRONG_TYPE),
        ("GET text", &bulk(b"value")),
        ("TTL text", b":-1\r\n"),
    ]);
}

#[test]
fn errors() {
    on_connection(|connection| {
        run(connection, "HSET error a 1 b 2", TWO);
        run(connection, "SET error-text value", OK);
        for key in ["error", "error-text", "error-missing"] {
            for (rest, error) in [
                ("NX XX FIELDS 1 a 3", SYNTAX),
                ("XX NX FIELDS 1 a 3", SYNTAX),
                ("FNX FXX FIELDS 1 a 3", SYNTAX),
                ("FXX FNX FIELDS 1 a 3", SYNTAX),
                ("EX 5 PX 5 FIELDS 1 a 3", SYNTAX),
                ("PX 5 EXAT 5 FIELDS 1 a 3", SYNTAX),
                ("EXAT 5 PXAT 5 FIELDS 1 a 3", SYNTAX),
                ("EX 5 KEEPTTL FIELDS 1 a 3", SYNTAX),
                ("KEEPTTL PXAT 5 FIELDS 1 a 3", SYNTAX),
                ("PERSIST FIELDS 1 a 3", SYNTAX),
                ("EX FIELDS 1 a 3", SYNTAX),
                ("NX XX FIELDS 0 a 3", SYNTAX),
                ("NX XX FIELDS x a 3", SYNTAX),
                ("EX 5 PX 5 FIELDS 2 a 3", SYNTAX),
                ("FIELDS x a 3", NOT_A_NUMBER),
                ("FIELDS 1.5 a 3", NOT_A_NUMBER),
                ("FIELDS 9223372036854775808 a 3", NOT_A_NUMBER),
                ("EX -1 FIELDS x a 3", NOT_A_NUMBER),
                ("FIELDS 0 a 3", COUNT),
                ("FIELDS -1 a 3", COUNT),
                ("FIELDS 2 a 3", COUNT),
                ("FIELDS 2 a 3 b", COUNT),
                ("FIELDS 1 a 3 b", COUNT),
                ("FIELDS 1 a 3 b 4", COUNT),
                ("FIELDS 1 a 3 EX 5", COUNT),
                ("FIELDS 4294967297 a 3", COUNT),
                ("FIELDS 9223372036854775807 a 3", COUNT),
                ("EX x FIELDS 0 a 3", COUNT),
                ("EX -1 FIELDS 2 a 3", COUNT),
                ("OTHER 1 a 3", COUNT),
                ("EX 5 FIELDS 1", COUNT),
                ("EX 5 FIELDS 1 a", COUNT),
                ("FIELDS 1 a", ARGUMENTS),
                ("FIELDS 0 a", ARGUMENTS),
                ("EX 5 FIELDS", ARGUMENTS),
                ("a 3", ARGUMENTS),
            ] {
                println!("{key} {rest}");
                run(connection, &format!("HSETEX {key} {rest}"), error);
            }
            run(connection, &format!("HSETEX {key}"), ARGUMENTS);
        }
        run(connection, "HSETEX", ARGUMENTS);
        run(connection, "EXISTS error-missing", ZERO);
        hgetall(connection, b"error", &[("a", "1"), ("b", "2")]);
    });
}

#[test]
fn wrong_times() {
    on_connection(|connection| {
        run(connection, "HSET wrong a 1", ONE);
        for (option, error) in [
            ("EX x", NOT_A_NUMBER),
            ("PX 1.5", NOT_A_NUMBER),
            ("EXAT +5", NOT_A_NUMBER),
            ("PXAT 9223372036854775808", NOT_A_NUMBER),
            ("EX -1", TIME),
            ("PX -1", TIME),
            ("EXAT -1", TIME),
            ("PXAT -1", TIME),
            ("EX 9223372036854775807", TIME),
            ("EX 9223372036854775", TIME),
            ("PX 9223372036854775807", TIME),
            ("EXAT 9223372036854775807", TIME),
        ] {
            println!("{option}");
            for start in ["wrong", "wrong FNX", "wrong-missing", "wrong-missing FXX"] {
                let line = format!("HSETEX {start} {option} FIELDS 1 a 2");
                run(connection, &line, error);
            }
            for start in ["wrong NX", "wrong-missing XX"] {
                let line = format!("HSETEX {start} {option} FIELDS 1 a 2");
                run(connection, &line, ZERO);
            }
        }
        run(connection, "EXISTS wrong-missing", ZERO);
        run(connection, "HTTL wrong FIELDS 1 a", NO_EXPIRY);
        hgetall(connection, b"wrong", &[("a", "1")]);
    });
}

#[test]
fn in_a_transaction() {
    let values = b"*3\r\n$1\r\n1\r\n$1\r\n2\r\n$-1\r\n";
    let replies = [b"*6\r\n", ONE, ZERO, SYNTAX, values, ONE, ONE].concat();
    check(&[
        ("MULTI", OK),
        ("HSETEX multi EX 5000 FIELDS 2 a 1 b 2", QUEUED),
        ("HSETEX multi FNX FIELDS 2 c 3 a 3", QUEUED),
        ("HSETEX multi NX XX FIELDS 1 a 3", QUEUED),
        ("HMGET multi a b c", QUEUED),
        ("HSETEX multi EXAT 1 FIELDS 1 a 3", QUEUED),
        ("HLEN multi", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check(&[("SET watched-text value", OK)]);
    check_watched(&[
        ("HSETEX watched XX FIELDS 1 a 1", ZERO, false),
        ("HSETEX watched FXX FIELDS 1 a 1", ZERO, false),
        ("HSETEX watched EXAT 1 FIELDS 1 a 1", ONE, false),
        ("HSETEX watched FIELDS 1 a 1", ONE, true),
        ("HSETEX watched FIELDS 1 a 1", ONE, true),
        ("HSETEX watched NX FIELDS 1 a 1", ZERO, false),
        ("HSETEX watched FNX FIELDS 2 b 1 a 1", ZERO, false),
        ("HSETEX watched KEEPTTL FIELDS 1 a 1", ONE, true),
        ("HSETEX watched EX 5000 FIELDS 1 a 1", ONE, true),
        ("HSETEX watched EXAT 1 FIELDS 1 x 1", ONE, false),
        ("HSETEX watched EX -1 FIELDS 1 a 1", TIME, false),
        ("HSETEX watched NX XX FIELDS 1 a 1", SYNTAX, false),
        ("HSETEX watched EXAT 1 FIELDS 1 a 1", ONE, true),
        ("HSETEX watched-text FIELDS 1 a 1", WRONG_TYPE, false),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "HSETEX hello EX 5000 FIELDS 1 a 1", ONE);
        run(connection, "HSETEX hello FNX FIELDS 1 a 2", ZERO);
        run(connection, "HGET hello a", &bulk(b"1"));
    });
}
