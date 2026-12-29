use support::{Connection, bulk, check, on_connection, request, run};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_LIST: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const LIMIT: &[u8] =
    b"-ERR syntax error, LIMIT is only supported in combination with either BYSCORE or BYLEX\r\n";

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_3(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in steps {
            println!("{line}");
            run(connection, line, reply);
        }
    });
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().to_string()
}

fn receive_bulk(connection: &mut Connection) -> String {
    let length = receive_line(connection);
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let bytes = connection.receive_exactly(length + 2);
    String::from_utf8(bytes).unwrap().trim_end().to_string()
}

fn member(number: usize) -> String {
    format!("member:{number:04}")
}

fn check_large(connection: &mut Connection, key: &str, options: &str, expected: &[String]) {
    for start in (0..1000).step_by(100) {
        let mut line = format!("ZADD {key}");
        for number in start..start + 100 {
            line += &format!(" {number} {}", member(number));
        }
        run(connection, &line, b":100\r\n");
    }
    let mut cursor = "0".to_string();
    let mut found = Vec::new();
    loop {
        let line = format!("ZSCAN {key} {cursor} {options}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        connection.expect_reply(b"*2\r\n");
        cursor = receive_bulk(connection);
        let count = receive_line(connection);
        let count: usize = count.strip_prefix('*').unwrap().parse().unwrap();
        found.extend((0..count).map(|_| receive_bulk(connection)));
        if cursor == "0" {
            break;
        }
    }
    found.sort();
    found.dedup();
    assert_eq!(found, expected);
}

#[test]
fn noscores() {
    check(&[
        ("ZADD small 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZSCAN small 0 NOSCORES",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZSCAN small 0 noscores",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZSCAN small 0 NOSCORES NOSCORES",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        ("ZSCAN small_missing 0 NOSCORES", b"*2\r\n$1\r\n0\r\n*0\r\n"),
    ]);
}

#[test]
fn noscores_with_match() {
    check(&[
        ("ZADD match 1 a1 2 a2 3 b", b":3\r\n"),
        (
            "ZSCAN match 0 NOSCORES MATCH a*",
            b"*2\r\n$1\r\n0\r\n*2\r\n$2\r\na1\r\n$2\r\na2\r\n",
        ),
        (
            "ZSCAN match 0 MATCH a* NOSCORES",
            b"*2\r\n$1\r\n0\r\n*2\r\n$2\r\na1\r\n$2\r\na2\r\n",
        ),
        (
            "ZSCAN match 0 MATCH c* NOSCORES",
            b"*2\r\n$1\r\n0\r\n*0\r\n",
        ),
    ]);
}

#[test]
fn noscores_with_count() {
    check(&[
        ("ZADD count 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZSCAN count 0 NOSCORES COUNT 10",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZSCAN count 0 COUNT 1 NOSCORES",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZSCAN count 0 COUNT 1 NOSCORES MATCH b",
            b"*2\r\n$1\r\n0\r\n*1\r\n$1\r\nb\r\n",
        ),
        ("ZSCAN count 0 NOSCORES COUNT 0", SYNTAX),
    ]);
}

#[test]
fn noscores_in_resp3() {
    check_3(&[
        ("ZADD small_3 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZSCAN small_3 0 NOSCORES",
            b"*2\r\n$1\r\n0\r\n*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZSCAN small_3 0 NOSCORES MATCH b COUNT 5",
            b"*2\r\n$1\r\n0\r\n*1\r\n$1\r\nb\r\n",
        ),
    ]);
}

#[test]
fn noscores_of_other_commands() {
    check(&[
        (
            "SCAN 0 NOSCORES",
            b"-ERR NOSCORES option can only be used in ZSCAN\r\n",
        ),
        ("SSCAN other 0 NOSCORES", b"*2\r\n$1\r\n0\r\n*0\r\n"),
        ("HSCAN other 0 NOSCORES", b"*2\r\n$1\r\n0\r\n*0\r\n"),
    ]);
}

#[test]
fn sismember() {
    check(&[
        ("SADD member a", ONE),
        ("SISMEMBER member a XX", ONE),
        ("SISMEMBER member b XX", ZERO),
        ("SISMEMBER member b xx", ZERO),
        ("SISMEMBER member_missing a XX", b":-1\r\n"),
        ("SISMEMBER member_missing a", ZERO),
    ]);
}

#[test]
fn sismember_of_another_type() {
    check(&[
        ("RPUSH member_list a", ONE),
        ("SISMEMBER member_list a XX", WRONG_TYPE),
    ]);
}

#[test]
fn sismember_place() {
    check(&[
        ("SADD place a XX", b":2\r\n"),
        ("SISMEMBER place a XX XX", SYNTAX),
        ("SISMEMBER place XX a", SYNTAX),
        ("SISMEMBER place a NX", SYNTAX),
        ("SISMEMBER place XX XX", ONE),
        ("SISMEMBER place_missing XX XX", b":-1\r\n"),
    ]);
}

#[test]
fn sismember_in_resp3() {
    check_3(&[
        ("SADD member_3 a", ONE),
        ("SISMEMBER member_3 a XX", ONE),
        ("SISMEMBER member_3 b XX", ZERO),
        ("SISMEMBER member_3_missing a XX", b":-1\r\n"),
    ]);
}

#[test]
fn zrange() {
    check(&[
        ("ZADD zrange 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGE zrange 0 -1 XX",
            b"*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        (
            "ZRANGE zrange 0 -1 xx",
            b"*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        ("ZRANGE zrange_missing 0 -1 XX", NO_LIST),
        (
            "ZRANGE zrange 0 -1 WITHSCORES XX",
            b"*6\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$1\r\n2\r\n$1\r\nc\r\n$1\r\n3\r\n",
        ),
        ("ZRANGE zrange_missing 0 -1 WITHSCORES XX", NO_LIST),
        (
            "ZRANGE zrange 0 -1 XX WITHSCORES",
            b"*6\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$1\r\n2\r\n$1\r\nc\r\n$1\r\n3\r\n",
        ),
        ("ZRANGE zrange_missing 0 -1 XX WITHSCORES", NO_LIST),
        ("ZRANGE zrange 5 9 XX", EMPTY),
        (
            "ZRANGE zrange 0 -1 XX XX",
            b"*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        ),
        ("ZRANGE zrange_missing 0 -1 XX XX", NO_LIST),
    ]);
}

#[test]
fn zrange_of_another_type() {
    check(&[
        ("SADD zrange_set a", ONE),
        ("ZRANGE zrange_set 0 -1 XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrange_in_resp3() {
    check_3(&[
        ("ZADD zrange_3 1 a 2 b", b":2\r\n"),
        ("ZRANGE zrange_3 0 -1 XX", b"*2\r\n$1\r\na\r\n$1\r\nb\r\n"),
        ("ZRANGE zrange_3_missing 0 -1 XX", NULL),
        ("ZRANGE zrange_3_missing 0 -1", EMPTY),
    ]);
}

#[test]
fn zrange_rev() {
    check(&[
        ("ZADD zrange_rev 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGE zrange_rev 0 1 REV XX",
            b"*2\r\n$1\r\nc\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGE zrange_rev 0 1 REV xx",
            b"*2\r\n$1\r\nc\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_rev_missing 0 1 REV XX", NO_LIST),
        (
            "ZRANGE zrange_rev 0 1 XX REV",
            b"*2\r\n$1\r\nc\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_rev_missing 0 1 XX REV", NO_LIST),
        (
            "ZRANGE zrange_rev 0 1 XX REV WITHSCORES",
            b"*4\r\n$1\r\nc\r\n$1\r\n3\r\n$1\r\nb\r\n$1\r\n2\r\n",
        ),
        ("ZRANGE zrange_rev_missing 0 1 XX REV WITHSCORES", NO_LIST),
        (
            "ZRANGE zrange_rev 0 1 REV XX XX",
            b"*2\r\n$1\r\nc\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_rev_missing 0 1 REV XX XX", NO_LIST),
    ]);
}

#[test]
fn zrange_rev_of_another_type() {
    check(&[
        ("SADD zrange_rev_set a", ONE),
        ("ZRANGE zrange_rev_set 0 1 REV XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrange_rev_in_resp3() {
    check_3(&[
        ("ZADD zrange_rev_3 1 a 2 b", b":2\r\n"),
        (
            "ZRANGE zrange_rev_3 0 1 REV XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZRANGE zrange_rev_3_missing 0 1 REV XX", NULL),
        ("ZRANGE zrange_rev_3_missing 0 1 REV", EMPTY),
    ]);
}

#[test]
fn zrange_byscore() {
    check(&[
        ("ZADD zrange_byscore 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE xx",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_byscore_missing 1 2 BYSCORE XX", NO_LIST),
        (
            "ZRANGE zrange_byscore 1 2 XX BYSCORE",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_byscore_missing 1 2 XX BYSCORE", NO_LIST),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE XX LIMIT 0 1",
            b"*1\r\n$1\r\na\r\n",
        ),
        (
            "ZRANGE zrange_byscore_missing 1 2 BYSCORE XX LIMIT 0 1",
            NO_LIST,
        ),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE LIMIT 0 1 XX",
            b"*1\r\n$1\r\na\r\n",
        ),
        (
            "ZRANGE zrange_byscore_missing 1 2 BYSCORE LIMIT 0 1 XX",
            NO_LIST,
        ),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE XX WITHSCORES",
            b"*4\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$1\r\n2\r\n",
        ),
        (
            "ZRANGE zrange_byscore_missing 1 2 BYSCORE XX WITHSCORES",
            NO_LIST,
        ),
        (
            "ZRANGE zrange_byscore 2 1 BYSCORE XX REV",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZRANGE zrange_byscore_missing 2 1 BYSCORE XX REV", NO_LIST),
        (
            "ZRANGE zrange_byscore 1 2 BYSCORE XX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_byscore_missing 1 2 BYSCORE XX XX", NO_LIST),
    ]);
}

#[test]
fn zrange_byscore_of_another_type() {
    check(&[
        ("SADD zrange_byscore_set a", ONE),
        ("ZRANGE zrange_byscore_set 1 2 BYSCORE XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrange_byscore_in_resp3() {
    check_3(&[
        ("ZADD zrange_byscore_3 1 a 2 b", b":2\r\n"),
        (
            "ZRANGE zrange_byscore_3 1 2 BYSCORE XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_byscore_3_missing 1 2 BYSCORE XX", NULL),
        ("ZRANGE zrange_byscore_3_missing 1 2 BYSCORE", EMPTY),
    ]);
}

#[test]
fn zrange_bylex() {
    check(&[
        ("ZADD zrange_bylex 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGE zrange_bylex [a [b BYLEX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGE zrange_bylex [a [b BYLEX xx",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_bylex_missing [a [b BYLEX XX", NO_LIST),
        (
            "ZRANGE zrange_bylex [a [b XX BYLEX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_bylex_missing [a [b XX BYLEX", NO_LIST),
        (
            "ZRANGE zrange_bylex [a [b BYLEX XX LIMIT 1 1",
            b"*1\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGE zrange_bylex_missing [a [b BYLEX XX LIMIT 1 1",
            NO_LIST,
        ),
        (
            "ZRANGE zrange_bylex [a [b BYLEX LIMIT 1 1 XX",
            b"*1\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGE zrange_bylex_missing [a [b BYLEX LIMIT 1 1 XX",
            NO_LIST,
        ),
        (
            "ZRANGE zrange_bylex [b [a XX BYLEX REV",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZRANGE zrange_bylex_missing [b [a XX BYLEX REV", NO_LIST),
        (
            "ZRANGE zrange_bylex [a [b BYLEX XX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_bylex_missing [a [b BYLEX XX XX", NO_LIST),
    ]);
}

#[test]
fn zrange_bylex_of_another_type() {
    check(&[
        ("SADD zrange_bylex_set a", ONE),
        ("ZRANGE zrange_bylex_set [a [b BYLEX XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrange_bylex_in_resp3() {
    check_3(&[
        ("ZADD zrange_bylex_3 1 a 2 b", b":2\r\n"),
        (
            "ZRANGE zrange_bylex_3 [a [b BYLEX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGE zrange_bylex_3_missing [a [b BYLEX XX", NULL),
        ("ZRANGE zrange_bylex_3_missing [a [b BYLEX", EMPTY),
    ]);
}

#[test]
fn zrange_errors() {
    check(&[
        ("ZADD errors 1 a", ONE),
        ("ZRANGE errors 0 -1 XX LIMIT 0 1", LIMIT),
        ("ZRANGE errors_missing 0 -1 XX LIMIT 0 1", LIMIT),
        ("ZRANGE errors_missing a b XX", NOT_A_NUMBER),
        (
            "ZRANGE errors_missing 0 1 BYSCORE LIMIT 0 XX 1",
            NOT_A_NUMBER,
        ),
        ("ZRANGE errors_missing 0 1 BYSCORE LIMIT XX", SYNTAX),
        ("ZRANGE errors_missing 0 -1 NX", SYNTAX),
    ]);
}

#[test]
fn zrevrange() {
    check(&[
        ("ZADD zrevrange 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZREVRANGE zrevrange 0 -1 XX",
            b"*3\r\n$1\r\nc\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGE zrevrange 0 -1 xx",
            b"*3\r\n$1\r\nc\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGE zrevrange_missing 0 -1 XX", NO_LIST),
        (
            "ZREVRANGE zrevrange 0 -1 WITHSCORES XX",
            b"*6\r\n$1\r\nc\r\n$1\r\n3\r\n$1\r\nb\r\n$1\r\n2\r\n$1\r\na\r\n$1\r\n1\r\n",
        ),
        ("ZREVRANGE zrevrange_missing 0 -1 WITHSCORES XX", NO_LIST),
        (
            "ZREVRANGE zrevrange 0 -1 XX WITHSCORES",
            b"*6\r\n$1\r\nc\r\n$1\r\n3\r\n$1\r\nb\r\n$1\r\n2\r\n$1\r\na\r\n$1\r\n1\r\n",
        ),
        ("ZREVRANGE zrevrange_missing 0 -1 XX WITHSCORES", NO_LIST),
        (
            "ZREVRANGE zrevrange 0 -1 XX XX",
            b"*3\r\n$1\r\nc\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGE zrevrange_missing 0 -1 XX XX", NO_LIST),
    ]);
}

#[test]
fn zrevrange_of_another_type() {
    check(&[
        ("SADD zrevrange_set a", ONE),
        ("ZREVRANGE zrevrange_set 0 -1 XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrevrange_in_resp3() {
    check_3(&[
        ("ZADD zrevrange_3 1 a 2 b", b":2\r\n"),
        (
            "ZREVRANGE zrevrange_3 0 -1 XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGE zrevrange_3_missing 0 -1 XX", NULL),
        ("ZREVRANGE zrevrange_3_missing 0 -1", EMPTY),
    ]);
}

#[test]
fn zrangebyscore() {
    check(&[
        ("ZADD zrangebyscore 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 xx",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYSCORE zrangebyscore_missing 1 2 XX", NO_LIST),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 XX LIMIT 0 1 WITHSCORES",
            b"*2\r\n$1\r\na\r\n$1\r\n1\r\n",
        ),
        (
            "ZRANGEBYSCORE zrangebyscore_missing 1 2 XX LIMIT 0 1 WITHSCORES",
            NO_LIST,
        ),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 LIMIT 0 1 XX",
            b"*1\r\n$1\r\na\r\n",
        ),
        (
            "ZRANGEBYSCORE zrangebyscore_missing 1 2 LIMIT 0 1 XX",
            NO_LIST,
        ),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 WITHSCORES LIMIT 0 1 XX",
            b"*2\r\n$1\r\na\r\n$1\r\n1\r\n",
        ),
        (
            "ZRANGEBYSCORE zrangebyscore_missing 1 2 WITHSCORES LIMIT 0 1 XX",
            NO_LIST,
        ),
        (
            "ZRANGEBYSCORE zrangebyscore 1 2 XX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYSCORE zrangebyscore_missing 1 2 XX XX", NO_LIST),
    ]);
}

#[test]
fn zrangebyscore_of_another_type() {
    check(&[
        ("SADD zrangebyscore_set a", ONE),
        ("ZRANGEBYSCORE zrangebyscore_set 1 2 XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrangebyscore_in_resp3() {
    check_3(&[
        ("ZADD zrangebyscore_3 1 a 2 b", b":2\r\n"),
        (
            "ZRANGEBYSCORE zrangebyscore_3 1 2 XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYSCORE zrangebyscore_3_missing 1 2 XX", NULL),
        ("ZRANGEBYSCORE zrangebyscore_3_missing 1 2", EMPTY),
    ]);
}

#[test]
fn zrevrangebyscore() {
    check(&[
        ("ZADD zrevrangebyscore 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 xx",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGEBYSCORE zrevrangebyscore_missing 2 1 XX", NO_LIST),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 XX LIMIT 0 1 WITHSCORES",
            b"*2\r\n$1\r\nb\r\n$1\r\n2\r\n",
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore_missing 2 1 XX LIMIT 0 1 WITHSCORES",
            NO_LIST,
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 LIMIT 0 1 XX",
            b"*1\r\n$1\r\nb\r\n",
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore_missing 2 1 LIMIT 0 1 XX",
            NO_LIST,
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 WITHSCORES LIMIT 0 1 XX",
            b"*2\r\n$1\r\nb\r\n$1\r\n2\r\n",
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore_missing 2 1 WITHSCORES LIMIT 0 1 XX",
            NO_LIST,
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore 2 1 XX XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore_missing 2 1 XX XX",
            NO_LIST,
        ),
    ]);
}

#[test]
fn zrevrangebyscore_of_another_type() {
    check(&[
        ("SADD zrevrangebyscore_set a", ONE),
        ("ZREVRANGEBYSCORE zrevrangebyscore_set 2 1 XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrevrangebyscore_in_resp3() {
    check_3(&[
        ("ZADD zrevrangebyscore_3 1 a 2 b", b":2\r\n"),
        (
            "ZREVRANGEBYSCORE zrevrangebyscore_3 2 1 XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGEBYSCORE zrevrangebyscore_3_missing 2 1 XX", NULL),
        ("ZREVRANGEBYSCORE zrevrangebyscore_3_missing 2 1", EMPTY),
    ]);
}

#[test]
fn zrangebylex() {
    check(&[
        ("ZADD zrangebylex 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZRANGEBYLEX zrangebylex [a [b XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGEBYLEX zrangebylex [a [b xx",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYLEX zrangebylex_missing [a [b XX", NO_LIST),
        (
            "ZRANGEBYLEX zrangebylex [a [b XX LIMIT 1 1",
            b"*1\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGEBYLEX zrangebylex_missing [a [b XX LIMIT 1 1",
            NO_LIST,
        ),
        (
            "ZRANGEBYLEX zrangebylex [a [b LIMIT 1 1 XX",
            b"*1\r\n$1\r\nb\r\n",
        ),
        (
            "ZRANGEBYLEX zrangebylex_missing [a [b LIMIT 1 1 XX",
            NO_LIST,
        ),
        (
            "ZRANGEBYLEX zrangebylex [a [b XX XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYLEX zrangebylex_missing [a [b XX XX", NO_LIST),
    ]);
}

#[test]
fn zrangebylex_of_another_type() {
    check(&[
        ("SADD zrangebylex_set a", ONE),
        ("ZRANGEBYLEX zrangebylex_set [a [b XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrangebylex_in_resp3() {
    check_3(&[
        ("ZADD zrangebylex_3 1 a 2 b", b":2\r\n"),
        (
            "ZRANGEBYLEX zrangebylex_3 [a [b XX",
            b"*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("ZRANGEBYLEX zrangebylex_3_missing [a [b XX", NULL),
        ("ZRANGEBYLEX zrangebylex_3_missing [a [b", EMPTY),
    ]);
}

#[test]
fn zrevrangebylex() {
    check(&[
        ("ZADD zrevrangebylex 1 a 2 b 3 c", b":3\r\n"),
        (
            "ZREVRANGEBYLEX zrevrangebylex [b [a XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGEBYLEX zrevrangebylex [b [a xx",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGEBYLEX zrevrangebylex_missing [b [a XX", NO_LIST),
        (
            "ZREVRANGEBYLEX zrevrangebylex [b [a XX LIMIT 1 1",
            b"*1\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGEBYLEX zrevrangebylex_missing [b [a XX LIMIT 1 1",
            NO_LIST,
        ),
        (
            "ZREVRANGEBYLEX zrevrangebylex [b [a LIMIT 1 1 XX",
            b"*1\r\n$1\r\na\r\n",
        ),
        (
            "ZREVRANGEBYLEX zrevrangebylex_missing [b [a LIMIT 1 1 XX",
            NO_LIST,
        ),
        (
            "ZREVRANGEBYLEX zrevrangebylex [b [a XX XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGEBYLEX zrevrangebylex_missing [b [a XX XX", NO_LIST),
    ]);
}

#[test]
fn zrevrangebylex_of_another_type() {
    check(&[
        ("SADD zrevrangebylex_set a", ONE),
        ("ZREVRANGEBYLEX zrevrangebylex_set [b [a XX", WRONG_TYPE),
    ]);
}

#[test]
fn zrevrangebylex_in_resp3() {
    check_3(&[
        ("ZADD zrevrangebylex_3 1 a 2 b", b":2\r\n"),
        (
            "ZREVRANGEBYLEX zrevrangebylex_3 [b [a XX",
            b"*2\r\n$1\r\nb\r\n$1\r\na\r\n",
        ),
        ("ZREVRANGEBYLEX zrevrangebylex_3_missing [b [a XX", NULL),
        ("ZREVRANGEBYLEX zrevrangebylex_3_missing [b [a", EMPTY),
    ]);
}

#[test]
fn noscores_of_a_large_set() {
    let all: Vec<_> = (0..1000).map(member).collect();
    on_connection(|connection| check_large(connection, "large", "NOSCORES", &all));
}

#[test]
fn noscores_of_a_large_set_with_match_and_count() {
    let some: Vec<_> = (500..600).map(member).collect();
    on_connection(|connection| {
        let options = "MATCH member:05* NOSCORES COUNT 100";
        check_large(connection, "large_match", options, &some);
    });
}

#[test]
fn noscores_of_a_large_set_in_resp3() {
    let all: Vec<_> = (0..1000).map(member).collect();
    on_connection(|connection| {
        hello_3(connection);
        check_large(connection, "large_3", "COUNT 50 NOSCORES", &all);
    });
}
