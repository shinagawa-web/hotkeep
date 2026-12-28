use std::collections::BTreeSet;
use support::{Connection, OK, check, on_connection, request, run};

const MOST_STEPS: usize = 10_000;
const SCAN_COUNT: &[u8] = b"-ERR wrong number of arguments for 'scan' command\r\n";
const HSCAN_COUNT: &[u8] = b"-ERR wrong number of arguments for 'hscan' command\r\n";
const CURSOR: &[u8] = b"-ERR invalid cursor\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NO_VALUES: &[u8] = b"-ERR NOVALUES option can only be used in HSCAN\r\n";
const TYPE: &[u8] = b"-ERR unknown type name 'nope'\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const EMPTY: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn read_length(connection: &mut Connection, kind: u8) -> usize {
    let line = read_line(connection);
    assert!(line[0] == kind, "received \"{}\"", line.escape_ascii());
    let digits = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn read_bulk(connection: &mut Connection) -> String {
    let length = read_length(connection, b'$');
    let mut bulk = connection.receive_exactly(length + 2);
    bulk.truncate(length);
    String::from_utf8(bulk).unwrap()
}

fn check_both(hash: &str, cases: &[(&str, &[u8])]) {
    on_connection(|connection| {
        run(connection, &format!("HSET {hash} a 1"), b":1\r\n");
        for (arguments, reply) in cases {
            run(connection, &format!("SCAN {arguments}"), reply);
            run(connection, &format!("HSCAN {hash} {arguments}"), reply);
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    check(&[
        ("SCAN", SCAN_COUNT),
        ("scan", SCAN_COUNT),
        ("HSCAN", HSCAN_COUNT),
        ("HSCAN missing", HSCAN_COUNT),
        ("hscan 0", HSCAN_COUNT),
    ]);
}

#[test]
fn bad_cursors() {
    check_both(
        "cursors",
        &[
            ("-1", CURSOR),
            ("18446744073709551616", CURSOR),
            ("99999999999999999999999", CURSOR),
            ("word", CURSOR),
            ("1a", CURSOR),
            ("1.0", CURSOR),
            ("0x10", CURSOR),
            ("", CURSOR),
        ],
    );
}

#[test]
fn bad_counts() {
    check_both(
        "counts",
        &[
            ("0 COUNT 0", SYNTAX),
            ("0 COUNT -1", SYNTAX),
            ("0 COUNT -9223372036854775808", SYNTAX),
            ("0 COUNT word", NUMBER),
            ("0 COUNT 1.5", NUMBER),
            ("0 COUNT 1a", NUMBER),
            ("0 COUNT ", NUMBER),
            ("0 COUNT 9223372036854775808", NUMBER),
        ],
    );
}

#[test]
fn options_without_value_and_unknown_options() {
    check_both(
        "options",
        &[
            ("0 COUNT", SYNTAX),
            ("0 MATCH", SYNTAX),
            ("0 TYPE", SYNTAX),
            ("0 MATCH a COUNT", SYNTAX),
            ("0 COUNT 5 MATCH", SYNTAX),
            ("0 nope", SYNTAX),
            ("0 nope 1", SYNTAX),
            ("0 MATCH a nope", SYNTAX),
            ("0 COUNT 5 6", SYNTAX),
        ],
    );
}

#[test]
fn options_of_the_other_command() {
    check(&[
        ("HSET other a 1", b":1\r\n"),
        ("HSCAN other 0 TYPE hash", SYNTAX),
        ("SCAN 0 NOVALUES", NO_VALUES),
        ("SCAN 0 MATCH a novalues", NO_VALUES),
    ]);
}

#[test]
fn other_types() {
    check(&[
        ("SET wrong:string a", OK),
        ("RPUSH wrong:list a", b":1\r\n"),
        ("SADD wrong:set a", b":1\r\n"),
        ("ZADD wrong:zset 1 a", b":1\r\n"),
        ("HSCAN wrong:string 0", WRONG_TYPE),
        ("HSCAN wrong:list 0", WRONG_TYPE),
        ("HSCAN wrong:set 0 NOVALUES", WRONG_TYPE),
        ("HSCAN wrong:zset 0 MATCH a COUNT 5", WRONG_TYPE),
    ]);
}

#[test]
fn first_error() {
    check_both(
        "first",
        &[
            ("word COUNT 0", CURSOR),
            ("word nope", CURSOR),
            ("0 COUNT 0 COUNT word", SYNTAX),
            ("0 COUNT word COUNT 0", NUMBER),
            ("0 COUNT word nope", NUMBER),
            ("0 nope COUNT word", SYNTAX),
        ],
    );
    check(&[
        ("SCAN word TYPE nope", CURSOR),
        ("SCAN 0 TYPE nope COUNT word", TYPE),
        ("SCAN 0 COUNT word TYPE nope", NUMBER),
        ("SCAN 0 COUNT 0 NOVALUES", SYNTAX),
        ("SCAN 0 NOVALUES COUNT 0", NO_VALUES),
    ]);
}

#[test]
fn key_is_looked_at_after_the_cursor_and_before_the_options() {
    check(&[
        ("SET order:string a", OK),
        ("HSCAN order:string word", CURSOR),
        ("HSCAN order:string 0 COUNT 0", WRONG_TYPE),
        ("HSCAN order:string 0 nope", WRONG_TYPE),
        ("HSCAN order:missing word", CURSOR),
        ("HSCAN order:missing 0 COUNT 0", EMPTY),
        ("HSCAN order:missing 0 nope", EMPTY),
        ("HSCAN order:missing 0 MATCH", EMPTY),
    ]);
}

#[test]
fn errors_inside_multi() {
    check(&[
        ("HSET multi:hash a 1", b":1\r\n"),
        ("SET multi:string a", OK),
        ("MULTI", OK),
        ("SCAN word", QUEUED),
        ("HSCAN multi:missing 0", QUEUED),
        ("HSCAN multi:string 0", QUEUED),
        ("HSCAN multi:hash 0 COUNT 0", QUEUED),
        ("SCAN 0 TYPE nope", QUEUED),
        (
            "EXEC",
            &[b"*5\r\n", CURSOR, EMPTY, WRONG_TYPE, SYNTAX, TYPE].concat(),
        ),
    ]);
}

#[test]
fn walks_inside_multi() {
    on_connection(|connection| {
        run(connection, "SET walk:string a", OK);
        run(connection, "HSET walk:hash a 1", b":1\r\n");
        for (command, options, expected) in [
            ("SCAN", "MATCH walk:*", &["walk:hash", "walk:string"][..]),
            ("HSCAN walk:hash", "NOVALUES", &["a"]),
            ("HSCAN walk:hash", "MATCH a", &["1", "a"]),
        ] {
            let mut cursor = "0".to_string();
            let mut all = BTreeSet::new();
            for _ in 0..MOST_STEPS {
                run(connection, "MULTI", OK);
                run(connection, &format!("{command} {cursor} {options}"), QUEUED);
                connection.send(&request(&[b"EXEC"]));
                connection.expect_reply(b"*1\r\n*2\r\n");
                cursor = read_bulk(connection);
                let count = read_length(connection, b'*');
                all.extend((0..count).map(|_| read_bulk(connection)));
                if cursor == "0" {
                    break;
                }
            }
            assert!(cursor == "0", "the walk does not end");
            assert!(all.iter().eq(expected), "{command} found {all:?}");
        }
    });
}

#[test]
fn wrong_numbers_of_arguments_inside_multi() {
    check(&[
        ("MULTI", OK),
        ("SCAN", SCAN_COUNT),
        ("EXEC", ABORTED),
        ("MULTI", OK),
        ("HSCAN multi:hash", HSCAN_COUNT),
        ("EXEC", ABORTED),
    ]);
}
