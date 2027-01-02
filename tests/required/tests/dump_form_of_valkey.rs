use std::ops::RangeInclusive;

use support::{Connection, MISSING, OK, exchange, on_connection, request, run};

const POLYNOMIAL: u64 = 0xad93d23594c935a9_u64.reverse_bits();
const END_LENGTH: usize = 10;
const SUM_LENGTH: usize = 8;
const KNOWN_VERSIONS: RangeInclusive<u16> = 11..=81;

fn dump(connection: &mut Connection, key: &str) -> Vec<u8> {
    connection.send(&request(&[b"DUMP", key.as_bytes()]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length).unwrap().trim_end();
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let mut dumped = connection.receive_exactly(length + 2);
    dumped.truncate(length);
    dumped
}

fn add_up(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL)
        })
    })
}

fn expect_form(connection: &mut Connection, key: &str) -> Vec<u8> {
    let dumped = dump(connection, key);
    let (summed, sum) = dumped.split_at(dumped.len() - SUM_LENGTH);
    let sum = u64::from_le_bytes(sum.try_into().unwrap());
    assert_eq!(sum, add_up(summed), "the sum of {key}");
    let version = summed.last_chunk().unwrap();
    let version = u16::from_le_bytes(*version);
    assert!(KNOWN_VERSIONS.contains(&version), "{key}: {version}");
    dumped
}

fn expect_same(connection: &mut Connection, key: &str, dumped: &[u8]) {
    let copy = format!("{key}:copy");
    let words = [b"RESTORE", copy.as_bytes(), b"0", dumped];
    exchange(connection, &request(&words), OK);
    let kind = format!("return redis.call('TYPE', '{key}').ok == redis.call('TYPE', '{copy}').ok");
    exchange(
        connection,
        &request(&[b"EVAL", kind.as_bytes(), b"0"]),
        b":1\r\n",
    );
}

#[test]
fn texts_have_the_form_of_valkey() {
    on_connection(|connection| {
        for (key, value, content) in [
            ("form:text", "value", &b"\0\x05value"[..]),
            ("form:byte", "-7", b"\0\xc0\xf9"),
            ("form:short", "300", b"\0\xc1\x2c\x01"),
            ("form:whole", "70000", b"\0\xc2\x70\x11\x01\0"),
            ("form:zeros", "007", b"\0\x03007"),
        ] {
            run(connection, &format!("SET {key} {value}"), OK);
            let dumped = expect_form(connection, key);
            let given = &dumped[..dumped.len() - END_LENGTH];
            assert_eq!(given, content, "{key}: {}", given.escape_ascii());
        }
        run(connection, "DUMP form:none", MISSING);
    });
}

#[test]
fn groups_have_the_form_of_valkey() {
    on_connection(|connection| {
        for (key, line, reply) in [
            ("form:list", "RPUSH form:list a 1 b", &b":3\r\n"[..]),
            ("form:set", "SADD form:set a 1 b", b":3\r\n"),
            ("form:hash", "HSET form:hash a 1 b 2", b":2\r\n"),
            ("form:sorted", "ZADD form:sorted 1 a 2.5 b", b":2\r\n"),
            ("form:stream", "XADD form:stream 1-1 a 1", b"$3\r\n1-1\r\n"),
        ] {
            run(connection, line, reply);
            let dumped = expect_form(connection, key);
            expect_same(connection, key, &dumped);
        }
        let line = "HPEXPIREAT form:hash 4000000000000 FIELDS 1 a";
        run(connection, line, b"*1\r\n:1\r\n");
        expect_form(connection, "form:hash");
    });
}
