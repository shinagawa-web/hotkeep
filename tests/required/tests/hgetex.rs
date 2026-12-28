use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, OK, array, bulk, check, exchange, expect_seconds_left, hgetall, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const NONE: &[u8] = b"*1\r\n$-1\r\n";
const NO_EXPIRY: &[u8] = b"*1\r\n:-1\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const COUNT: &[u8] =
    b"-ERR numfields should be greater than 0 and match the provided number of fields\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'hgetex' command\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'hgetex' command\r\n";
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
        run(connection, "HSET plain a 1 b 2 c 3", THREE);
        run(
            connection,
            "HGETEX plain EX 5000 FIELDS 1 a",
            &array(&["1"]),
        );
        let reply = array(&["3", "1"]);
        run(connection, "HGETEX plain FIELDS 2 c a", &reply);
        run(connection, "hgetex plain fields 1 b", &array(&["2"]));
        expect_time_left(connection, "plain", "a");
        let reply = b"*2\r\n:-1\r\n:-1\r\n";
        run(connection, "HTTL plain FIELDS 2 b c", reply);
        let fields = [("a", "1"), ("b", "2"), ("c", "3")];
        hgetall(connection, b"plain", &fields);
    });
}

#[test]
fn with_each_time() {
    let end = seconds_from_now(5000);
    on_connection(|connection| {
        run(connection, "HSET time a 1 b 2 c 3", THREE);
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
            run(
                connection,
                "HGETEX time PERSIST FIELDS 2 a b",
                &array(&["1", "2"]),
            );
            let line = format!("HGETEX time {option} FIELDS 2 b a");
            run(connection, &line, &array(&["2", "1"]));
            expect_time_left(connection, "time", "a");
            expect_time_left(connection, "time", "b");
            run(connection, "HTTL time FIELDS 1 c", NO_EXPIRY);
        }
        run(connection, "TTL time", b":-1\r\n");
    });
}

#[test]
fn exact_times() {
    let end = seconds_from_now(5000);
    on_connection(|connection| {
        run(connection, "HSET exact a 1 b 2", TWO);
        let line = format!("HGETEX exact EXAT {end} FIELDS 1 a");
        run(connection, &line, &array(&["1"]));
        let reply = format!("*1\r\n:{end}000\r\n");
        let line = "HPEXPIRETIME exact FIELDS 1 a";
        run(connection, line, reply.as_bytes());
        let line = format!("HGETEX exact PXAT {end}123 FIELDS 1 a");
        run(connection, &line, &array(&["1"]));
        let reply = format!("*1\r\n:{end}123\r\n");
        let line = "HPEXPIRETIME exact FIELDS 1 a";
        run(connection, line, reply.as_bytes());
        let line = "HGETEX exact PXAT 9223372036854775807 FIELDS 1 b";
        run(connection, line, &array(&["2"]));
        let reply = b"*1\r\n:9223372036854775807\r\n";
        run(connection, "HPEXPIRETIME exact FIELDS 1 b", reply);
    });
}

#[test]
fn with_persist() {
    on_connection(|connection| {
        run(connection, "HSET persist a 1 b 2 c 3", THREE);
        let line = "HGETEX persist EX 5000 FIELDS 2 a b";
        run(connection, line, &array(&["1", "2"]));
        let reply = b"*3\r\n$1\r\n1\r\n$1\r\n3\r\n$-1\r\n";
        run(connection, "HGETEX persist PERSIST FIELDS 3 a c x", reply);
        run(connection, "HTTL persist FIELDS 1 a", NO_EXPIRY);
        run(connection, "HTTL persist FIELDS 1 c", NO_EXPIRY);
        expect_time_left(connection, "persist", "b");
        let line = "HGETEX persist persist PERSIST FIELDS 1 b";
        run(connection, line, &array(&["2"]));
        run(connection, "HTTL persist FIELDS 1 b", NO_EXPIRY);
    });
}

#[test]
fn missing_fields() {
    on_connection(|connection| {
        run(connection, "HSET missing a 1", ONE);
        let reply = b"*3\r\n$-1\r\n$1\r\n1\r\n$-1\r\n";
        run(connection, "HGETEX missing FIELDS 3 x a A", reply);
        run(connection, "HGETEX missing EX 5000 FIELDS 3 x a A", reply);
        expect_time_left(connection, "missing", "a");
        run(connection, "HTTL missing FIELDS 1 x", b"*1\r\n:-2\r\n");
        run(connection, "HGETEX missing EXAT 1 FIELDS 1 x", NONE);
        hgetall(connection, b"missing", &[("a", "1")]);
    });
}

#[test]
fn missing_keys() {
    let none = b"*2\r\n$-1\r\n$-1\r\n";
    check(&[
        ("HGETEX none FIELDS 1 a", NONE),
        ("HGETEX none EX 5000 FIELDS 2 a b", none),
        ("HGETEX none EXAT 1 FIELDS 2 a a", none),
        ("HGETEX none PERSIST FIELDS 1 a", NONE),
        ("HGETEX none EX x FIELDS 1 a", NOT_A_NUMBER),
        ("HGETEX none EX -1 FIELDS 1 a", TIME),
        ("EXISTS none", ZERO),
    ]);
}

#[test]
fn the_same_field_twice() {
    on_connection(|connection| {
        run(connection, "HSET twice a 1 b 2", TWO);
        let both = array(&["1", "1"]);
        run(connection, "HGETEX twice FIELDS 2 a a", &both);
        run(connection, "HGETEX twice EX 5000 FIELDS 2 a a", &both);
        expect_time_left(connection, "twice", "a");
        run(connection, "HGETEX twice PERSIST FIELDS 2 a a", &both);
        run(connection, "HTTL twice FIELDS 1 a", NO_EXPIRY);
        let reply = b"*2\r\n$1\r\n1\r\n$-1\r\n";
        run(connection, "HGETEX twice EXAT 1 FIELDS 2 a a", reply);
        hgetall(connection, b"twice", &[("b", "2")]);
    });
}

#[test]
fn time_in_the_past() {
    on_connection(|connection| {
        for option in ["EX 0", "PX 0", "EXAT 0", "EXAT 1", "PXAT 0", "PXAT 1"] {
            println!("{option}");
            run(connection, "HSET past a 1 b 2", TWO);
            let line = format!("HGETEX past {option} FIELDS 1 a");
            run(connection, &line, &array(&["1"]));
            run(connection, "HEXISTS past a", ZERO);
            hgetall(connection, b"past", &[("b", "2")]);
            let line = format!("HGETEX past {option} FIELDS 2 a b");
            run(connection, &line, b"*2\r\n$-1\r\n$1\r\n2\r\n");
            run(connection, "EXISTS past", ZERO);
            run(connection, "TYPE past", b"+none\r\n");
        }
    });
}

#[test]
fn expired_fields_are_missing() {
    on_connection(|connection| {
        run(connection, "HSET expired a 1 b 2", TWO);
        run(connection, "HGETEX expired PX 1 FIELDS 1 a", &array(&["1"]));
        wait_until_expired(connection, "expired", "a");
        let reply = b"*2\r\n$-1\r\n$1\r\n2\r\n";
        run(connection, "HGETEX expired FIELDS 2 a b", reply);
        run(connection, "HGETEX expired PERSIST FIELDS 2 a b", reply);
        run(connection, "HGETEX expired EX 5000 FIELDS 2 a b", reply);
        run(connection, "HEXISTS expired a", ZERO);
        hgetall(connection, b"expired", &[("b", "2")]);
    });
}

#[test]
fn time_of_the_key_stays() {
    on_connection(|connection| {
        run(connection, "HSET key-time a 1 b 2", TWO);
        run(connection, "EXPIRE key-time 5000", ONE);
        for option in ["EX 100", "PERSIST", "EXAT 1"] {
            let line = format!("HGETEX key-time {option} FIELDS 1 a");
            run(connection, &line, &array(&["1"]));
            expect_seconds_left(connection, "key-time", 5000);
        }
    });
}

#[test]
fn bytes_and_option_names() {
    let key = b"bytes\xff";
    on_connection(|connection| {
        let hset = request(&[b"HSET", key, b"\x00\xff", b"\r\n\xfe", b"", b""]);
        exchange(connection, &hset, TWO);
        let reply = array(&[&b""[..], b"\r\n\xfe"]);
        for option in [&b"5000"[..], b"0"] {
            let words: [&[u8]; 8] = [
                b"HGETEX",
                key,
                b"EX",
                option,
                b"FIELDS",
                b"2",
                b"",
                b"\x00\xff",
            ];
            exchange(connection, &request(&words), &reply);
        }
        exchange(connection, &request(&[b"EXISTS", key]), ZERO);
        run(connection, "HSET names FIELDS 1 EX 2 PERSIST 3", THREE);
        let line = "HGETEX names EX 5000 FIELDS 3 EX PERSIST FIELDS";
        run(connection, line, &array(&["2", "3", "1"]));
        expect_time_left(connection, "names", "PERSIST");
    });
}

#[test]
fn large_hashes() {
    let fields: Vec<_> = (0..1000).map(|number| format!("field-{number}")).collect();
    let mut hset: Vec<&[u8]> = vec![b"HSET", b"large"];
    hset.extend(fields.iter().flat_map(|field| [field.as_bytes(); 2]));
    let hgetex = |time: &'static [u8]| {
        let mut words: Vec<&[u8]> = vec![b"HGETEX", b"large", b"EX", time, b"FIELDS", b"999"];
        words.extend(fields[1..].iter().map(String::as_bytes));
        request(&words)
    };
    on_connection(|connection| {
        exchange(connection, &request(&hset), b":1000\r\n");
        exchange(connection, &hgetex(b"5000"), &array(&fields[1..]));
        expect_time_left(connection, "large", "field-1");
        expect_time_left(connection, "large", "field-999");
        run(connection, "HTTL large FIELDS 1 field-0", NO_EXPIRY);
        exchange(connection, &hgetex(b"0"), &array(&fields[1..]));
        hgetall(connection, b"large", &[("field-0", "field-0")]);
    });
}

#[test]
fn wrong_types() {
    check(&[
        ("SET text value", OK),
        ("RPUSH list value", ONE),
        ("HGETEX text FIELDS 1 a", WRONG_TYPE),
        ("HGETEX list EX 5000 FIELDS 2 a b", WRONG_TYPE),
        ("HGETEX text PERSIST FIELDS 1 a", WRONG_TYPE),
        ("HGETEX text EX x FIELDS 1 a", WRONG_TYPE),
        ("HGETEX text EX -1 FIELDS 1 a", WRONG_TYPE),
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
                ("EX 5 PX 5 FIELDS 1 a", SYNTAX),
                ("PX 5 EXAT 5 FIELDS 1 a", SYNTAX),
                ("EXAT 5 PXAT 5 FIELDS 1 a", SYNTAX),
                ("EX 5 PERSIST FIELDS 1 a", SYNTAX),
                ("PERSIST PXAT 5 FIELDS 1 a", SYNTAX),
                ("KEEPTTL FIELDS 1 a", SYNTAX),
                ("NX FIELDS 1 a", SYNTAX),
                ("FNX FIELDS 1 a", SYNTAX),
                ("EX FIELDS 1 a", SYNTAX),
                ("PERSIST 5 FIELDS 1 a", SYNTAX),
                ("NX FIELDS 0 a", SYNTAX),
                ("NX FIELDS x a", SYNTAX),
                ("EX 5 PX 5 FIELDS 2 a", SYNTAX),
                ("FIELDS x a", NOT_A_NUMBER),
                ("FIELDS 1.5 a", NOT_A_NUMBER),
                ("FIELDS 9223372036854775808 a", NOT_A_NUMBER),
                ("EX -1 FIELDS x a", NOT_A_NUMBER),
                ("FIELDS 0 a", COUNT),
                ("FIELDS -1 a", COUNT),
                ("FIELDS 2 a", COUNT),
                ("FIELDS 1 a b", COUNT),
                ("FIELDS 1 a EX 5", COUNT),
                ("FIELDS 4294967297 a", COUNT),
                ("FIELDS 9223372036854775807 a", COUNT),
                ("EX x FIELDS 0 a", COUNT),
                ("EX -1 FIELDS 2 a", COUNT),
                ("OTHER 1 a", COUNT),
                ("EX 5 PX 5 OTHER 1 a", COUNT),
                ("EX 5 1 a", COUNT),
                ("EX 5 FIELDS", COUNT),
                ("EX 5 FIELDS 1", COUNT),
                ("FIELDS 1", ARGUMENTS),
                ("FIELDS 0", ARGUMENTS),
                ("EX 5", ARGUMENTS),
            ] {
                println!("{key} {rest}");
                run(connection, &format!("HGETEX {key} {rest}"), error);
            }
            run(connection, &format!("HGETEX {key}"), ARGUMENTS);
        }
        run(connection, "HGETEX", ARGUMENTS);
        hgetall(connection, b"error", &[("a", "1"), ("b", "2")]);
        let reply = b"*2\r\n:-1\r\n:-1\r\n";
        run(connection, "HTTL error FIELDS 2 a b", reply);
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
            for field in ["a", "x"] {
                let line = format!("HGETEX wrong {option} FIELDS 1 {field}");
                run(connection, &line, error);
            }
        }
        run(connection, "HTTL wrong FIELDS 1 a", NO_EXPIRY);
        hgetall(connection, b"wrong", &[("a", "1")]);
    });
}

#[test]
fn in_a_transaction() {
    let one = array(&["1"]);
    let replies = [b"*6\r\n", TWO, &one, SYNTAX, &one, NONE, ONE].concat();
    check(&[
        ("MULTI", OK),
        ("HSET multi a 1 b 2", QUEUED),
        ("HGETEX multi EX 5000 FIELDS 1 a", QUEUED),
        ("HGETEX multi EX 5 PERSIST FIELDS 1 a", QUEUED),
        ("HGETEX multi EXAT 1 FIELDS 1 a", QUEUED),
        ("HGETEX multi FIELDS 1 a", QUEUED),
        ("HLEN multi", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check(&[
        ("HSET watched a 1 b 2", TWO),
        ("SET watched-text value", OK),
    ]);
    let one = &array(&["1"]);
    let two = &array(&["2"]);
    check_watched(&[
        ("HGETEX watched FIELDS 1 a", one, false),
        ("HGETEX watched PERSIST FIELDS 1 a", one, false),
        ("HGETEX watched EX 5000 FIELDS 1 x", NONE, false),
        ("HGETEX watched EXAT 1 FIELDS 1 x", NONE, false),
        ("HGETEX watched EX -1 FIELDS 1 a", TIME, false),
        ("HGETEX watched EX 5 PX 5 FIELDS 1 a", SYNTAX, false),
        ("HGETEX watched EX 5000 FIELDS 1 a", one, true),
        ("HGETEX watched PXAT 9000000000000 FIELDS 1 a", one, true),
        ("HGETEX watched PXAT 9000000000000 FIELDS 1 a", one, true),
        ("HGETEX watched FIELDS 1 a", one, false),
        ("HGETEX watched PERSIST FIELDS 1 a", one, true),
        ("HGETEX watched EXAT 1 FIELDS 1 a", one, true),
        ("HGETEX watched EXAT 1 FIELDS 1 b", two, true),
        ("HGETEX watched EX 5000 FIELDS 1 b", NONE, false),
        ("HGETEX watched-text EX 5 FIELDS 1 a", WRONG_TYPE, false),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        run(connection, "HSET hello a 1 b 2", TWO);
        hello_3(connection);
        let reply = b"*2\r\n_\r\n$1\r\n1\r\n";
        run(connection, "HGETEX hello FIELDS 2 x a", reply);
        run(connection, "HGETEX hello EX 5000 FIELDS 2 x a", reply);
        let line = "HGETEX hello-missing FIELDS 1 a";
        run(connection, line, b"*1\r\n_\r\n");
    });
}
