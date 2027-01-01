use support::{
    Connection, OK, bulk, exchange, expect_list, expect_set, get, hgetall, on_connection, request,
    run, server_memory,
};

const DAMAGED: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const BUSY: &[u8] = b"-BUSYKEY Target key name already exists.\r\n";
const ONE: &[u8] = b"\x00\xc0\x01\x51\x00\x80\x8d\x93\x54\xb2\xcc\x9f\x81";
const LETTERS: &[u8] = b"\x00\xc3\x09\x40\x64\x01\x61\x61\xe0\x57\x00\x01\x61\x61\
    \x51\x00\x4e\x56\xc1\xe5\xd3\xa0\x7c\x0c";
const LIST: u8 = 1;
const SET: u8 = 2;
const HASH: u8 = 4;
const SORTED_SET: u8 = 5;
const POLYNOMIAL: u64 = 0xad93d23594c935a9;
const MEMBERS: usize = 600;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn with_version(value: &[u8], version: u16) -> Vec<u8> {
    let content = [value, &version.to_le_bytes()].concat();
    let sum = checksum(&content).to_le_bytes();
    [&content[..], &sum].concat()
}

fn restore(connection: &mut Connection, key: &str, dumped: &[u8], reply: &[u8]) {
    let words = [b"RESTORE", key.as_bytes(), b"0", dumped, b"REPLACE"];
    exchange(connection, &request(&words), reply);
}

fn restore_value(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    restore(connection, key, &with_version(value, 81), reply);
}

fn expect_bad(connection: &mut Connection, key: &str, values: &[&[u8]]) {
    for value in values {
        restore_value(connection, key, value, BAD_DATA);
    }
    run(connection, &format!("EXISTS {key}"), b":0\r\n");
}

fn write_length(length: usize) -> Vec<u8> {
    match length {
        0..0x40 => vec![length as u8],
        0x40..0x4000 => (length as u16 | 0x4000).to_be_bytes().into(),
        _ => [&[0x80][..], &(length as u32).to_be_bytes()].concat(),
    }
}

fn write_text(text: &str) -> Vec<u8> {
    [&write_length(text.len()), text.as_bytes()].concat()
}

fn write_group(kind: u8, entries: &[Vec<u8>]) -> Vec<u8> {
    [&[kind][..], &write_length(entries.len()), &entries.concat()].concat()
}

fn names(start: &str) -> Vec<String> {
    let names = (0..MEMBERS).map(|number| format!("{start}:{number}"));
    names.collect()
}

#[test]
fn numbers_are_restored() {
    on_connection(|connection| {
        restore(connection, "valkey:number", ONE, OK);
        get(connection, b"valkey:number", &bulk(b"1"));
        run(connection, "INCR valkey:number", b":2\r\n");
        let numbers: [(&[u8], &[u8]); 8] = [
            (b"\x00\xc0\x7f", b"127"),
            (b"\x00\xc0\x80", b"-128"),
            (b"\x00\xc1\x2c\x01", b"300"),
            (b"\x00\xc1\x7f\xff", b"-129"),
            (b"\x00\xc2\x70\x11\x01\x00", b"70000"),
            (b"\x00\xc2\xff\xff\xff\x7f", b"2147483647"),
            (b"\x00\xc2\x00\x00\x00\x80", b"-2147483648"),
            (b"\x00\x0a2147483648", b"2147483648"),
        ];
        for (value, number) in numbers {
            restore_value(connection, "valkey:number", value, OK);
            get(connection, b"valkey:number", &bulk(number));
        }
    });
}

#[test]
fn texts_with_each_form_of_length_are_restored() {
    on_connection(|connection| {
        let long = "b".repeat(20000);
        for text in [
            "",
            "a",
            "007",
            &long[..63],
            &long[..64],
            &long[..16383],
            &long,
        ] {
            let value = [&[0][..], &write_text(text)].concat();
            restore_value(connection, "valkey:text", &value, OK);
            get(connection, b"valkey:text", &bulk(text.as_bytes()));
        }
        let value = b"\x00\x81\x00\x00\x00\x00\x00\x00\x00\x03abc";
        restore_value(connection, "valkey:text", value, OK);
        get(connection, b"valkey:text", &bulk(b"abc"));
    });
}

#[test]
fn packed_texts_are_restored() {
    on_connection(|connection| {
        restore(connection, "valkey:packed", LETTERS, OK);
        get(connection, b"valkey:packed", &bulk(&[b'a'; 100]));
        let value = b"\x00\xc3\x0e\x11\x02abc\x20\x02\x80\x05\x04 then";
        restore_value(connection, "valkey:packed", value, OK);
        get(connection, b"valkey:packed", &bulk(b"abcabcabcabc then"));
    });
}

#[test]
fn packed_texts_that_are_wrong_are_refused() {
    on_connection(|connection| {
        restore(connection, "valkey:unpacked", LETTERS, OK);
        run(connection, "DEL valkey:unpacked", b":1\r\n");
        expect_bad(
            connection,
            "valkey:unpacked",
            &[
                b"\x00\xc3\x02\x02\x00a",
                b"\x00\xc3\x04\x04\x00a\x20\x01",
                b"\x00\xc3\x04\x02\x00a\x20\x00",
                b"\x00\xc3\x03\x03\x03ab",
                b"\x00\xc3\x03\x04\x00a\x20",
                b"\x00\xc3\x03\x0a\x00a\xe0",
                b"\x00\xc3\x02\x81\x00\x00\x00\xff\xff\xff\xff\xff\x00a",
                b"\x00\xc3\x02\x80\x20\x00\x00\x01\x00a",
            ],
        );
    });
}

#[test]
fn many_values_of_a_list_are_restored() {
    on_connection(|connection| {
        let values = names("value");
        let entries: Vec<_> = values.iter().map(|value| write_text(value)).collect();
        restore_value(connection, "valkey:list", &write_group(LIST, &entries), OK);
        expect_list(connection, b"valkey:list", &values);
        let value = b"\x01\x04\x01a\xc0\x07\x00\x01a";
        restore_value(connection, "valkey:list", value, OK);
        expect_list(connection, b"valkey:list", &["a", "7", "", "a"]);
    });
}

#[test]
fn many_members_of_a_set_are_restored() {
    on_connection(|connection| {
        let members = names("member");
        let entries: Vec<_> = members.iter().map(|member| write_text(member)).collect();
        restore_value(connection, "valkey:set", &write_group(SET, &entries), OK);
        expect_set(connection, b"valkey:set", &members);
        let value = b"\x02\x03\x01a\xc0\x07\xc1\x2c\x01";
        restore_value(connection, "valkey:set", value, OK);
        expect_set(connection, b"valkey:set", &["a", "7", "300"]);
    });
}

#[test]
fn many_fields_of_a_hash_are_restored() {
    on_connection(|connection| {
        let (fields, values) = (names("field"), names("value"));
        let pairs = fields.iter().zip(&values);
        let entries: Vec<_> = pairs
            .map(|(field, value)| [write_text(field), write_text(value)].concat())
            .collect();
        restore_value(connection, "valkey:hash", &write_group(HASH, &entries), OK);
        run(connection, "HLEN valkey:hash", b":600\r\n");
        for (field, value) in fields.iter().zip(&values) {
            let line = format!("HGET valkey:hash {field}");
            run(connection, &line, &bulk(value.as_bytes()));
        }
        restore_value(connection, "valkey:hash", b"\x04\x01\x01a\xc0\x07", OK);
        hgetall(connection, b"valkey:hash", &[("a", "7")]);
    });
}

#[test]
fn many_members_of_a_sorted_set_are_restored() {
    on_connection(|connection| {
        let members = names("member");
        let scores = (0..MEMBERS).map(|number| 300.0 - number as f64 / 2.0);
        let entries: Vec<_> = members
            .iter()
            .zip(scores)
            .map(|(member, score)| [&write_text(member)[..], &score.to_le_bytes()].concat())
            .collect();
        let value = write_group(SORTED_SET, &entries);
        restore_value(connection, "valkey:sorted", &value, OK);
        run(connection, "ZCARD valkey:sorted", b":600\r\n");
        for (place, member) in members.iter().rev().enumerate() {
            let line = format!("ZRANK valkey:sorted {member}");
            run(connection, &line, format!(":{place}\r\n").as_bytes());
        }
        run(connection, "ZSCORE valkey:sorted member:1", &bulk(b"299.5"));
        let ends = [
            entry(b"most", f64::INFINITY),
            entry(b"least", f64::NEG_INFINITY),
        ];
        let value = write_group(SORTED_SET, &ends);
        restore_value(connection, "valkey:sorted", &value, OK);
        run(
            connection,
            "ZRANGE valkey:sorted 0 -1 WITHSCORES",
            b"*4\r\n$5\r\nleast\r\n$4\r\n-inf\r\n$4\r\nmost\r\n$3\r\ninf\r\n",
        );
    });
}

fn entry(name: &[u8], score: f64) -> Vec<u8> {
    [&[name.len() as u8][..], name, &score.to_le_bytes()].concat()
}

#[test]
fn versions_that_valkey_reads() {
    on_connection(|connection| {
        for version in [1, 9, 10, 11, 80, 81] {
            let dumped = with_version(b"\x00\xc0\x01", version);
            restore(connection, "valkey:version", &dumped, OK);
            get(connection, b"valkey:version", &bulk(b"1"));
        }
        for version in [0, 12, 79, 82, 0x5000] {
            let dumped = with_version(b"\x00\xc0\x02", version);
            restore(connection, "valkey:version", &dumped, DAMAGED);
        }
        get(connection, b"valkey:version", &bulk(b"1"));
    });
}

#[test]
fn a_wrong_checksum_and_cut_bytes_are_refused() {
    on_connection(|connection| {
        for dumped in [ONE, LETTERS] {
            restore(connection, "valkey:damaged", dumped, OK);
            run(connection, "DEL valkey:damaged", b":1\r\n");
            for length in 0..dumped.len() {
                restore(connection, "valkey:damaged", &dumped[..length], DAMAGED);
                let mut changed = dumped.to_vec();
                changed[length] ^= 1;
                restore(connection, "valkey:damaged", &changed, DAMAGED);
            }
            let without_sum = [&dumped[..dumped.len() - 8], &[0; 8]].concat();
            restore(connection, "valkey:damaged", &without_sum, DAMAGED);
        }
        run(connection, "EXISTS valkey:damaged", b":0\r\n");
    });
}

#[test]
fn lengths_that_are_too_large_take_no_memory() {
    on_connection(|connection| {
        let before = server_memory();
        // Valkey takes the memory for a set, a hash or a sorted set of 2^32 members.
        let lengths: [(&[u8], &[u8]); 4] = [
            (b"\x7f\xff", &[0, LIST, SET, HASH, SORTED_SET]),
            (b"\x80\x1f\xff\xff\xff", &[0, LIST]),
            (b"\x80\xff\xff\xff\xff", &[0, LIST]),
            (
                b"\x81\xff\xff\xff\xff\xff\xff\xff\xff",
                &[0, LIST, SET, HASH, SORTED_SET],
            ),
        ];
        for (length, kinds) in lengths {
            for kind in kinds {
                let value = [&[*kind], length, b"\x01a"].concat();
                expect_bad(connection, "valkey:large", &[&value]);
            }
        }
        let taken = server_memory().saturating_sub(before);
        assert!(taken < 64 * 1024 * 1024, "{taken} bytes more");
    });
}

#[test]
fn values_that_are_wrong_are_refused() {
    on_connection(|connection| {
        let twice = [entry(b"a", 1.0), entry(b"a", 2.0)];
        expect_bad(
            connection,
            "valkey:wrong",
            &[
                b"",
                b"\x63\xc0\x01",
                b"\x00\x82\x00\x00\x00\x01a",
                b"\x00\xc4",
                b"\x01\x00",
                b"\x02\x00",
                b"\x04\x00",
                b"\x05\x00",
                b"\x02\x02\x01a\x01a",
                b"\x04\x02\x01a\x01b\x01a\x01c",
                &write_group(SORTED_SET, &twice),
                &write_group(SORTED_SET, &[entry(b"a", f64::NAN)]),
            ],
        );
    });
}

#[test]
fn a_present_key_stays_when_the_value_is_wrong() {
    on_connection(|connection| {
        restore(connection, "valkey:present", ONE, OK);
        restore_value(connection, "valkey:present", b"\x02\x00", BAD_DATA);
        let empty = with_version(b"\x02\x00", 80);
        for dumped in [ONE, &empty] {
            let words = [b"RESTORE", &b"valkey:present"[..], b"0", dumped];
            exchange(connection, &request(&words), BUSY);
        }
        get(connection, b"valkey:present", &bulk(b"1"));
    });
}
