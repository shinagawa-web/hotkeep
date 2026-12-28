use support::{
    Connection, OK, bulk, expect_list, expect_seconds_left, get, on_connection, on_connections,
    request, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'bitop' command\r\n";
const ONE_SOURCE: &[u8] = b"-ERR BITOP NOT must be called with a single source key.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const LARGE: usize = 1024 * 1024;

type Combine = fn(u8, u8) -> u8;

const OPERATIONS: [(&str, Combine); 3] = [
    ("AND", |a, b| a & b),
    ("OR", |a, b| a | b),
    ("XOR", |a, b| a ^ b),
];

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn pattern(length: usize, step: usize) -> Vec<u8> {
    (0..length)
        .map(|index| (index * step + index / 251 + 1) as u8)
        .collect()
}

fn combined(values: &[&[u8]], combine: Combine) -> Vec<u8> {
    let length = values.iter().map(|value| value.len()).max().unwrap();
    let byte = |value: &[u8], index: usize| value.get(index).copied().unwrap_or(0);
    (0..length)
        .map(|index| {
            let bytes = values.iter().map(|value| byte(value, index));
            bytes.reduce(combine).unwrap()
        })
        .collect()
}

fn check_all_operations(connection: &mut Connection, name: &str, values: &[&[u8]]) {
    let mut keys = String::new();
    for (index, value) in values.iter().enumerate() {
        let key = format!("{name}-{index}");
        set(connection, key.as_bytes(), value);
        keys += &format!(" {key}");
    }
    let target = format!("{name}-target");
    for (operation, combine) in OPERATIONS {
        let expected = combined(values, combine);
        let line = format!("BITOP {operation} {target}{keys}");
        run(connection, &line, &number(expected.len()));
        get(connection, target.as_bytes(), &bulk(&expected));
    }
    let opposite: Vec<_> = values[0].iter().map(|byte| !byte).collect();
    let line = format!("BITOP NOT {target} {name}-0");
    run(connection, &line, &number(opposite.len()));
    get(connection, target.as_bytes(), &bulk(&opposite));
}

#[test]
fn every_operation() {
    on_connection(|connection| {
        set(connection, b"every-a", b"\xf0\x0f\xff");
        set(connection, b"every-b", b"\x3c");
        set(connection, b"every-c", b"\x55\xaa");
        for (line, value) in [
            ("BITOP AND every every-a every-b every-c", b"\x10\x00\x00"),
            ("BITOP OR every every-a every-b every-c", b"\xfd\xaf\xff"),
            ("BITOP XOR every every-a every-b every-c", b"\x99\xa5\xff"),
            ("BITOP NOT every every-a", b"\x0f\xf0\x00"),
            ("bitop and every every-a", b"\xf0\x0f\xff"),
            ("BITOP Xor every every-a every-a", b"\x00\x00\x00"),
        ] {
            run(connection, line, THREE);
            get(connection, b"every", &bulk(value));
        }
        run(connection, "TYPE every", b"+string\r\n");
    });
}

#[test]
fn values_of_different_lengths() {
    on_connection(|connection| {
        for length in [1, 7, 8, 9, 31, 32, 33, 63, 64, 65, 130] {
            let first = pattern(length, 37);
            for other in [1, 8, 33, 64, 129] {
                let second = pattern(other, 91);
                let third = pattern(other / 2 + 1, 203);
                check_all_operations(connection, "lengths", &[&first, &second, &third]);
            }
        }
        let many: Vec<_> = (1..=20).map(|count| pattern(count * 5, count)).collect();
        let many: Vec<_> = many.iter().map(Vec::as_slice).collect();
        check_all_operations(connection, "many", &many);
    });
}

#[test]
fn missing_and_empty_sources() {
    on_connection(|connection| {
        set(connection, b"missing-a", b"\xf0\x0f");
        run(connection, "SET missing-empty ", OK);
        for source in ["missing-none", "missing-empty"] {
            for (operation, value) in [
                ("AND", b"\x00\x00"),
                ("OR", b"\xf0\x0f"),
                ("XOR", b"\xf0\x0f"),
            ] {
                for sources in [format!("missing-a {source}"), format!("{source} missing-a")] {
                    let line = format!("BITOP {operation} missing-target {sources}");
                    run(connection, &line, TWO);
                    get(connection, b"missing-target", &bulk(value));
                }
            }
        }
        run(connection, "EXISTS missing-none", ZERO);
    });
}

#[test]
fn only_missing_or_empty_sources_remove_the_target() {
    on_connection(|connection| {
        run(connection, "SET removed-empty ", OK);
        for sources in ["AND none-a none-b", "OR none-a", "XOR none-a", "NOT none-a"] {
            let (operation, keys) = sources.split_once(' ').unwrap();
            for keys in [keys, "removed-empty"] {
                let line = format!("BITOP {operation} removed {keys}");
                run(connection, "SET removed old", OK);
                run(connection, &line, ZERO);
                run(connection, "EXISTS removed", ZERO);
                run(connection, &line, ZERO);
                run(connection, "EXISTS removed", ZERO);
            }
        }
        run(connection, "RPUSH removed a", ONE);
        run(connection, "BITOP AND removed none-a", ZERO);
        run(connection, "EXISTS removed", ZERO);
        run(connection, "BITOP NOT removed-empty removed-empty", ZERO);
        run(connection, "EXISTS removed-empty", ZERO);
    });
}

#[test]
fn target_among_the_sources() {
    on_connection(|connection| {
        set(connection, b"among", b"\xf0\x0f");
        set(connection, b"among-b", b"\x3c\xff\x81");
        for (line, value) in [
            ("BITOP OR among among among-b", b"\xfc\xff\x81"),
            ("BITOP XOR among among-b among", b"\xc0\x00\x00"),
            ("BITOP NOT among among", b"\x3f\xff\xff"),
            ("BITOP AND among among among-b among", b"\x3c\xff\x81"),
            ("BITOP XOR among among among", b"\x00\x00\x00"),
        ] {
            run(connection, line, THREE);
            get(connection, b"among", &bulk(value));
        }
        get(connection, b"among-b", &bulk(b"\x3c\xff\x81"));
    });
}

#[test]
fn target_of_another_type_or_with_an_expiry() {
    on_connection(|connection| {
        run(connection, "SET replaced-a 12", OK);
        run(connection, "SET replaced-b 3 EX 5000", OK);
        run(connection, "RPUSH replaced a b", TWO);
        run(connection, "BITOP OR replaced replaced-a replaced-b", TWO);
        get(connection, b"replaced", &bulk(b"32"));
        run(connection, "INCR replaced", b":33\r\n");
        run(connection, "TTL replaced", NO_EXPIRY);
        run(connection, "EXPIRE replaced 5000", ONE);
        run(connection, "BITOP AND replaced replaced-b", ONE);
        run(connection, "TTL replaced", NO_EXPIRY);
        expect_seconds_left(connection, "replaced-b", 5000);
        run(connection, "BITOP OR replaced-b replaced-b", ONE);
        run(connection, "TTL replaced-b", NO_EXPIRY);
    });
}

#[test]
fn values_of_1_mb() {
    let first = pattern(LARGE, 37);
    let second = pattern(LARGE, 91);
    let third = pattern(LARGE / 2 + 3, 203);
    on_connection(|connection| {
        check_all_operations(connection, "large", &[&first, &second, &third]);
    });
}

#[test]
fn watched_target() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        run(other, "SET watched-a a", OK);
        run(other, "RPUSH watched-list a", ONE);
        for (key, line, reply, changes) in [
            ("watched", "BITOP OR watched watched-a", ONE, true),
            ("watched", "BITOP OR watched watched-a", ONE, true),
            ("watched-a", "BITOP NOT watched watched-a", ONE, false),
            (
                "watched",
                "BITOP AND watched watched-a watched-list",
                WRONG_TYPE,
                false,
            ),
            ("watched", "BITOP NOPE watched watched-a", SYNTAX, false),
            ("watched", "BITOP AND watched watched-none", ZERO, true),
            ("watched", "BITOP AND watched watched-none", ZERO, false),
        ] {
            println!("{line}");
            run(watcher, &format!("WATCH {key}"), OK);
            run(other, line, reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", if changes { NOT_RUN } else { RUN });
        }
    });
}

#[test]
fn errors_change_nothing() {
    on_connection(|connection| {
        run(connection, "SET errors old", OK);
        run(connection, "SET errors-a a", OK);
        run(connection, "RPUSH errors-list a", ONE);
        for (line, reply) in [
            ("BITOP", ARGUMENTS),
            ("BITOP AND", ARGUMENTS),
            ("BITOP AND errors", ARGUMENTS),
            ("BITOP NOPE errors", ARGUMENTS),
            ("BITOP NOPE errors errors-a", SYNTAX),
            ("BITOP  errors errors-a", SYNTAX),
            ("BITOP NOPE errors errors-list", SYNTAX),
            ("BITOP NOT errors errors-a errors-a", ONE_SOURCE),
            ("BITOP NOT errors errors-a errors-none", ONE_SOURCE),
            ("BITOP NOT errors errors-a errors-list", ONE_SOURCE),
            ("BITOP NOT errors errors-list", WRONG_TYPE),
            ("BITOP AND errors errors-a errors-list", WRONG_TYPE),
            ("BITOP OR errors errors-none errors-list", WRONG_TYPE),
            ("BITOP XOR errors-list errors-list errors-a", WRONG_TYPE),
        ] {
            println!("{line}");
            run(connection, line, reply);
        }
        get(connection, b"errors", &bulk(b"old"));
        expect_list(connection, b"errors-list", &["a"]);
    });
}

#[test]
fn command_info() {
    on_connection(|connection| {
        connection.send(&request(&[b"COMMAND", b"INFO", b"BITOP"]));
        connection.send(&request(&[b"PING"]));
        let mut reply = Vec::new();
        while !reply.ends_with(b"+PONG\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        let reply = String::from_utf8(reply).unwrap();
        let lines: Vec<_> = reply.lines().collect();
        assert_eq!(lines[0], "*1");
        assert_eq!(lines[2..5], ["$5", "bitop", ":-4"]);
        let flags: usize = lines[5].trim_start_matches('*').parse().unwrap();
        assert_eq!(lines[6 + flags..][..3], [":2", ":-1", ":1"]);
    });
}
