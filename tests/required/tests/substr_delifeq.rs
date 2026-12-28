use support::{
    Connection, MISSING, OK, check, exchange, on_connection, on_connections, request, run,
    then_disconnect,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const EMPTY: &[u8] = b"$0\r\n\r\n";
const HELLO: &[u8] = b"$5\r\nhello\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn wrong_count(name: &str) -> Vec<u8> {
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn check_command_info(name: &str, words: &str) {
    then_disconnect(|connection| {
        connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
        assert_eq!(receive_line(connection), "*1");
        assert!(receive_line(connection).starts_with('*'));
        assert_eq!(receive_line(connection), format!("${}", name.len()));
        assert_eq!(receive_line(connection), name);
        assert_eq!(receive_line(connection), words, "words of {name}");
        let flags = receive_line(connection);
        for _ in 0..flags[1..].parse().unwrap() {
            receive_line(connection);
        }
        let positions = [(); 3].map(|()| receive_line(connection));
        assert_eq!(positions, [":1", ":1", ":1"], "key positions of {name}");
    });
}

#[test]
fn substr_gives_the_same_as_getrange() {
    on_connection(|connection| {
        run(connection, "SET same hello", OK);
        for (positions, reply) in [
            ("0 -1", HELLO),
            ("0 100", HELLO),
            ("-100 100", HELLO),
            ("0 9223372036854775807", HELLO),
            ("-9223372036854775808 -1", HELLO),
            ("0 0", b"$1\r\nh\r\n"),
            ("1 3", b"$3\r\nell\r\n"),
            ("-3 -2", b"$2\r\nll\r\n"),
            ("-100 -50", b"$1\r\nh\r\n"),
            ("3 1", EMPTY),
            ("-1 -3", EMPTY),
            ("5 10", EMPTY),
        ] {
            for command in ["SUBSTR", "GETRANGE", "substr"] {
                run(connection, &format!("{command} same {positions}"), reply);
            }
        }
        run(connection, "GET same", HELLO);
    });
}

#[test]
fn substr_of_missing_keys_and_numbers() {
    check(&[
        ("SUBSTR substr-missing 0 -1", EMPTY),
        ("EXISTS substr-missing", ZERO),
        ("SET substr-number 12345", OK),
        ("SUBSTR substr-number 1 3", b"$3\r\n234\r\n"),
        ("INCR substr-number", b":12346\r\n"),
    ]);
}

#[test]
fn substr_errors() {
    let count = wrong_count("substr");
    check(&[
        ("SET substr-error hello", OK),
        ("RPUSH substr-list a", ONE),
        ("SUBSTR substr-error x 1", NOT_A_NUMBER),
        ("SUBSTR substr-error 1 x", NOT_A_NUMBER),
        ("SUBSTR substr-error 0 1.5", NOT_A_NUMBER),
        ("SUBSTR substr-error 0 9223372036854775808", NOT_A_NUMBER),
        ("SUBSTR substr-list 0 1", WRONG_TYPE),
        ("SUBSTR substr-list x 1", NOT_A_NUMBER),
        ("SUBSTR", &count),
        ("SUBSTR substr-error", &count),
        ("SUBSTR substr-error 0", &count),
        ("SUBSTR substr-error 0 1 2", &count),
    ]);
}

#[test]
fn delifeq_deletes_only_an_equal_value() {
    check(&[
        ("SET equal hello", OK),
        ("DELIFEQ equal other", ZERO),
        ("DELIFEQ equal HELLO", ZERO),
        ("DELIFEQ equal hell", ZERO),
        ("DELIFEQ equal hello!", ZERO),
        ("DELIFEQ equal ", ZERO),
        ("GET equal", HELLO),
        ("DELIFEQ equal hello", ONE),
        ("GET equal", MISSING),
        ("EXISTS equal", ZERO),
        ("DELIFEQ equal hello", ZERO),
        ("SET equal hello", OK),
        ("delifeq equal hello", ONE),
    ]);
}

#[test]
fn delifeq_of_missing_keys_and_empty_values() {
    check(&[
        ("DELIFEQ delifeq-missing hello", ZERO),
        ("DELIFEQ delifeq-missing ", ZERO),
        ("EXISTS delifeq-missing", ZERO),
        ("SET delifeq-empty ", OK),
        ("DELIFEQ delifeq-empty ", ONE),
        ("EXISTS delifeq-empty", ZERO),
    ]);
}

#[test]
fn delifeq_compares_numbers_as_text() {
    on_connection(|connection| {
        run(connection, "SET delifeq-number 12", OK);
        for other in ["012", "+12", "12.0", "13", "1"] {
            run(connection, &format!("DELIFEQ delifeq-number {other}"), ZERO);
        }
        let with_space = request(&[b"DELIFEQ", b"delifeq-number", b" 12"]);
        exchange(connection, &with_space, ZERO);
        run(connection, "INCR delifeq-number", b":13\r\n");
        run(connection, "DELIFEQ delifeq-number 12", ZERO);
        run(connection, "DELIFEQ delifeq-number 13", ONE);
        run(connection, "EXISTS delifeq-number", ZERO);
    });
}

#[test]
fn delifeq_errors() {
    let count = wrong_count("delifeq");
    check(&[
        ("SET delifeq-error hello", OK),
        ("RPUSH delifeq-list a", ONE),
        ("DELIFEQ delifeq-list a", WRONG_TYPE),
        ("LLEN delifeq-list", ONE),
        ("DELIFEQ", &count),
        ("DELIFEQ delifeq-error", &count),
        ("DELIFEQ delifeq-error hello hello", &count),
        ("GET delifeq-error", HELLO),
    ]);
}

#[test]
fn delifeq_and_watch() {
    on_connections(2, |connections| {
        run(&mut connections[1], "SET watched hello", OK);
        run(&mut connections[1], "RPUSH watched-list a", ONE);
        for (key, value, reply, result) in [
            ("watched", "other", ZERO, RUN),
            ("watched-list", "a", WRONG_TYPE, RUN),
            ("watched", "hello", ONE, NOT_RUN),
            ("watched", "hello", ZERO, RUN),
        ] {
            run(&mut connections[0], &format!("WATCH {key}"), OK);
            run(
                &mut connections[1],
                &format!("DELIFEQ {key} {value}"),
                reply,
            );
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            run(&mut connections[0], "EXEC", result);
        }
    });
}

#[test]
fn inside_a_transaction() {
    let replies = [b"*5\r\n", OK, b"$2\r\nel\r\n", ZERO, ONE, ZERO].concat();
    check(&[
        ("MULTI", OK),
        ("SET queued hello", QUEUED),
        ("SUBSTR queued 1 2", QUEUED),
        ("DELIFEQ queued other", QUEUED),
        ("DELIFEQ queued hello", QUEUED),
        ("EXISTS queued", QUEUED),
        ("EXEC", &replies),
        ("EXISTS queued", ZERO),
    ]);
}

#[test]
fn command_info() {
    check_command_info("substr", ":4");
    check_command_info("delifeq", ":3");
}
