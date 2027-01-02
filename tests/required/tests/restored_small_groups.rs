use support::{
    Connection, OK, bulk, exchange, expect_list, expect_set, hgetall, on_connection, request, run,
};

const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const SET_OF_VALKEY: &[u8] = b"\x0b\x0e\x02\x00\x00\x00\x03\x00\x00\x00\x01\x00\x02\x00\x03\x00\
    \x51\x00\x03\xf7\x28\x00\x0e\xa3\xc3\x66";
const HASH_OF_VALKEY: &[u8] = b"\x10\x13\x13\x00\x00\x00\x04\x00\x81a\x02\x01\x01\x81b\x02\
    \x82xy\x03\xff\x51\x00\xcb\x0a\x92\x71\x15\xf2\xfc\x9d";
const TEXTS_OF_VALKEY: &[u8] = b"\x14\x0f\x0f\x00\x00\x00\x03\x00\x81a\x02\x81b\x02\x07\x01\xff\
    \x51\x00\xa5\x5f\xc0\x89\x70\x88\x70\x2e";
const SORTED_SET_OF_VALKEY: &[u8] = b"\x11\x1d\x1d\x00\x00\x00\x06\x00\x81c\x02\x84-inf\x05\
    \x81a\x02\x01\x01\x81b\x02\x832.5\x04\xff\x51\x00\x9f\x67\x47\x79\x82\xd2\xbc\x40";
const PACKED_LIST_OF_VALKEY: &[u8] = b"\x12\x01\x02\xc3\x14\x40\x73\x07\x73\x00\x00\x00\x09\x00\
    \x8aa\xe0\x00\x00\x00\x0b\xe0\x56\x0b\x01\x0b\xff\x51\x00\xb2\x81\x57\x73\x8f\xd0\xd3\x76";
const WHOLE_SET: u8 = 11;
const HASH: u8 = 16;
const SORTED_SET: u8 = 17;
const LIST: u8 = 18;
const SET: u8 = 20;
const POLYNOMIAL: u64 = 0xad93d23594c935a9;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn restore(connection: &mut Connection, key: &str, dumped: &[u8], reply: &[u8]) {
    let words = [b"RESTORE", key.as_bytes(), b"0", dumped, b"REPLACE"];
    exchange(connection, &request(&words), reply);
}

fn restore_value(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    let content = [value, b"\x51\x00"].concat();
    let sum = checksum(&content).to_le_bytes();
    restore(connection, key, &[&content[..], &sum].concat(), reply);
}

fn expect_bad(connection: &mut Connection, key: &str, values: &[Vec<u8>]) {
    run(connection, &format!("DEL {key}"), b":1\r\n");
    for value in values {
        restore_value(connection, key, value, BAD_DATA);
    }
    run(connection, &format!("EXISTS {key}"), b":0\r\n");
}

fn write_text(text: &[u8]) -> Vec<u8> {
    [&[0x80][..], &(text.len() as u32).to_be_bytes(), text].concat()
}

fn group(kind: u8, content: &[u8]) -> Vec<u8> {
    [&[kind][..], &write_text(content)].concat()
}

fn whole_numbers(width: u32, count: u32, numbers: &[i64]) -> Vec<u8> {
    let bytes = numbers.iter().map(|number| number.to_le_bytes());
    let bytes = bytes.flat_map(|bytes| bytes.into_iter().take(width as usize));
    let start = [width.to_le_bytes(), count.to_le_bytes()].concat();
    start.into_iter().chain(bytes).collect()
}

fn listpack_with(total: usize, count: u16, entries: &[Vec<u8>], end: &[u8]) -> Vec<u8> {
    let start = [&(total as u32).to_le_bytes()[..], &count.to_le_bytes()].concat();
    [&start, &entries.concat(), end].concat()
}

fn listpack(entries: &[Vec<u8>]) -> Vec<u8> {
    let total = entries.concat().len() + 7;
    listpack_with(total, entries.len() as u16, entries, b"\xff")
}

fn with_size(entry: &[u8]) -> Vec<u8> {
    let size = entry.len();
    let widths = [127, 16382, 2097150, 268435454];
    let width = widths.iter().filter(|most| size > **most).count() + 1;
    with_size_in(width, entry)
}

fn with_size_in(width: usize, entry: &[u8]) -> Vec<u8> {
    let sevens = (0..width).rev().map(|place| {
        let mark = if place + 1 == width { 0 } else { 0x80 };
        (entry.len() >> (place * 7)) as u8 & 0x7f | mark
    });
    entry.iter().copied().chain(sevens).collect()
}

fn entry(text: &str) -> Vec<u8> {
    let length = text.len();
    let start = match length {
        0..64 => vec![0x80 | length as u8],
        64..4096 => (0xe000 | length as u16).to_be_bytes().into(),
        _ => [&[0xf0][..], &(length as u32).to_le_bytes()].concat(),
    };
    with_size(&[&start, text.as_bytes()].concat())
}

fn entries(texts: &[&str]) -> Vec<Vec<u8>> {
    texts.iter().map(|text| entry(text)).collect()
}

fn small(kind: u8, texts: &[&str]) -> Vec<u8> {
    group(kind, &listpack(&entries(texts)))
}

fn list(nodes: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let nodes = nodes.iter().map(|(kind, bytes)| group(*kind, bytes));
    let nodes: Vec<_> = nodes.collect();
    [&[LIST, nodes.len() as u8][..], &nodes.concat()].concat()
}

#[test]
fn groups_that_valkey_dumped_are_restored() {
    on_connection(|connection| {
        restore(connection, "dumped:set", SET_OF_VALKEY, OK);
        expect_set(connection, b"dumped:set", &["1", "2", "3"]);
        restore(connection, "dumped:hash", HASH_OF_VALKEY, OK);
        hgetall(connection, b"dumped:hash", &[("a", "1"), ("b", "xy")]);
        restore(connection, "dumped:texts", TEXTS_OF_VALKEY, OK);
        expect_set(connection, b"dumped:texts", &["a", "b", "7"]);
        restore(connection, "dumped:sorted", SORTED_SET_OF_VALKEY, OK);
        run(
            connection,
            "ZRANGE dumped:sorted 0 -1 WITHSCORES",
            b"*6\r\n$1\r\nc\r\n$4\r\n-inf\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$3\r\n2.5\r\n",
        );
    });
}

#[test]
fn sets_with_each_width_of_number_are_restored() {
    on_connection(|connection| {
        let sets: [(u32, &[i64]); 4] = [
            (2, &[i16::MIN.into(), -1, 0, i16::MAX.into()]),
            (4, &[i32::MIN.into(), -40000, 7, i32::MAX.into()]),
            (8, &[i64::MIN, -3000000000, 7, i64::MAX]),
            (2, &Vec::from_iter(-300..300)),
        ];
        for (width, numbers) in sets {
            let bytes = whole_numbers(width, numbers.len() as u32, numbers);
            restore_value(connection, "small:whole", &group(WHOLE_SET, &bytes), OK);
            let members: Vec<_> = numbers.iter().map(i64::to_string).collect();
            expect_set(connection, b"small:whole", &members);
        }
    });
}

#[test]
fn a_packed_list_is_restored() {
    on_connection(|connection| {
        restore(connection, "small:packed", PACKED_LIST_OF_VALKEY, OK);
        expect_list(connection, b"small:packed", &["aaaaaaaaaa"; 9]);
    });
}

#[test]
fn sets_of_numbers_that_are_wrong_are_refused() {
    on_connection(|connection| {
        restore(connection, "small:unordered", SET_OF_VALKEY, OK);
        let whole = whole_numbers(4, 2, &[1, 2]);
        let mut wrong = vec![
            whole_numbers(2, 0, &[]),
            whole_numbers(2, 2, &[2, 1]),
            whole_numbers(2, 2, &[1, 1]),
            whole_numbers(2, 3, &[1, 2]),
            whole_numbers(2, 1, &[1, 2]),
            whole_numbers(3, 1, &[1]),
            whole_numbers(0, 0, &[]),
            whole_numbers(8, u32::MAX, &[1]),
        ];
        wrong.extend((0..whole.len()).map(|length| whole[..length].to_vec()));
        let wrong: Vec<_> = wrong.iter().map(|set| group(WHOLE_SET, set)).collect();
        expect_bad(connection, "small:unordered", &wrong);
    });
}

#[test]
fn each_form_of_number_is_restored() {
    on_connection(|connection| {
        let numbers: [(&[u8], &str); 15] = [
            (b"\x00", "0"),
            (b"\x7f", "127"),
            (b"\xc0\x80", "128"),
            (b"\xcf\xff", "4095"),
            (b"\xd0\x00", "-4096"),
            (b"\xdf\xff", "-1"),
            (b"\xf1\xff\x7f", "32767"),
            (b"\xf1\x00\x80", "-32768"),
            (b"\xf2\xff\xff\x7f", "8388607"),
            (b"\xf2\x00\x00\x80", "-8388608"),
            (b"\xf2\xfe\xff\xff", "-2"),
            (b"\xf3\xff\xff\xff\x7f", "2147483647"),
            (b"\xf3\x00\x00\x00\x80", "-2147483648"),
            (
                b"\xf4\xff\xff\xff\xff\xff\xff\xff\x7f",
                "9223372036854775807",
            ),
            (
                b"\xf4\x00\x00\x00\x00\x00\x00\x00\x80",
                "-9223372036854775808",
            ),
        ];
        let node: Vec<_> = numbers.iter().map(|(bytes, _)| with_size(bytes)).collect();
        let values = numbers.map(|(_, number)| number);
        let value = list(&[(2, listpack(&node))]);
        restore_value(connection, "small:numbers", &value, OK);
        expect_list(connection, b"small:numbers", &values);
        restore_value(
            connection,
            "small:numbers",
            &group(SET, &listpack(&node)),
            OK,
        );
        expect_set(connection, b"small:numbers", &values);
    });
}

#[test]
fn texts_with_each_form_of_length_are_restored() {
    on_connection(|connection| {
        let long = "t".repeat(2097152);
        let lengths = [
            0, 1, 63, 64, 125, 126, 4095, 4096, 16377, 16378, 16379, 2097145, 2097146, 2097147,
        ];
        let texts = lengths.map(|length| &long[..length]);
        let value = list(&[(2, listpack(&entries(&texts)))]);
        restore_value(connection, "small:texts", &value, OK);
        expect_list(connection, b"small:texts", &texts);
        let fields = ["a", texts[2], "b", texts[3], "c", texts[6], "d", texts[7]];
        restore_value(connection, "small:texts", &small(HASH, &fields), OK);
        let pairs = [0, 2, 4, 6].map(|place| (fields[place], fields[place + 1]));
        hgetall(connection, b"small:texts", &pairs);
    });
}

#[test]
fn lists_of_several_nodes_are_restored() {
    on_connection(|connection| {
        let long = "v".repeat(9000);
        let nodes = [
            (2, listpack(&entries(&["a", "b"]))),
            (1, long.clone().into_bytes()),
            (2, listpack(&[])),
            (2, listpack(&entries(&["c", ""]))),
            (1, b"short".into()),
        ];
        restore_value(connection, "small:list", &list(&nodes), OK);
        let values = ["a", "b", &long, "c", "", "short"];
        expect_list(connection, b"small:list", &values);
        restore_value(connection, "small:list", &list(&nodes[1..2]), OK);
        expect_list(connection, b"small:list", &[&long]);
        run(connection, "RPUSH small:list d", b":2\r\n");
    });
}

#[test]
fn lists_that_are_wrong_are_refused() {
    on_connection(|connection| {
        let node = listpack(&entries(&["a", "b"]));
        let right = list(&[(2, node.clone()), (1, b"long".into())]);
        restore_value(connection, "small:nodes", &right, OK);
        let mut wrong = vec![
            list(&[]),
            list(&[(2, listpack(&[]))]),
            list(&[(1, Vec::new())]),
            list(&[(0, node.clone())]),
            list(&[(3, node.clone())]),
            list(&[(2, node[1..].to_vec())]),
            [&[LIST, 0x81][..], &[0xff; 8], &right[2..]].concat(),
        ];
        // Valkey takes the version and the checksum for the last bytes of a text that is cut.
        wrong.extend((1..right.len() - 4).map(|length| right[..length].to_vec()));
        expect_bad(connection, "small:nodes", &wrong);
    });
}

#[test]
fn entries_without_a_known_count_are_restored() {
    on_connection(|connection| {
        let pair = [entry("a"), with_size(b"\x01")];
        let content = listpack_with(12, u16::MAX, &pair, b"\xff");
        restore_value(connection, "small:hash", &group(HASH, &content), OK);
        hgetall(connection, b"small:hash", &[("a", "1")]);
        restore_value(connection, "small:set", &group(SET, &content), OK);
        expect_set(connection, b"small:set", &["a", "1"]);
        restore_value(connection, "small:sorted", &group(SORTED_SET, &content), OK);
        run(connection, "ZSCORE small:sorted a", &bulk(b"1"));
    });
}

#[test]
fn members_that_are_doubled_or_missing_are_refused() {
    on_connection(|connection| {
        restore(connection, "small:doubled", TEXTS_OF_VALKEY, OK);
        let wrong = [
            small(SET, &[]),
            small(SET, &["a", "b", "a"]),
            group(SET, &listpack(&[entry("7"), with_size(b"\x07")])),
            small(HASH, &[]),
            small(HASH, &["a"]),
            small(HASH, &["a", "1", "b"]),
            small(HASH, &["a", "1", "a", "2"]),
            small(SORTED_SET, &[]),
            small(SORTED_SET, &["a"]),
            small(SORTED_SET, &["a", "1", "b"]),
            small(SORTED_SET, &["a", "1", "a", "2"]),
            small(SORTED_SET, &["a", "nan"]),
            small(99, &["a", "1"]),
        ];
        expect_bad(connection, "small:doubled", &wrong);
    });
}

#[test]
fn listpacks_with_wrong_totals_are_refused() {
    on_connection(|connection| {
        restore(connection, "small:totals", HASH_OF_VALKEY, OK);
        let pair = entries(&["a", "b"]);
        let listpacks = [
            listpack_with(12, 2, &pair, b"\xff"),
            listpack_with(14, 2, &pair, b"\xff"),
            listpack_with(0, 2, &pair, b"\xff"),
            listpack_with(13, 0, &pair, b"\xff"),
            listpack_with(13, 1, &pair, b"\xff"),
            listpack_with(13, 4, &pair, b"\xff"),
            listpack_with(13, 2, &pair, b"\x00"),
            listpack_with(12, 2, &pair, b""),
            listpack(&[entry("a"), entry("b"), b"\xff".into(), entry("c")]),
        ];
        let wrong = listpacks.iter().flat_map(|content| {
            let kinds = [HASH, SET, SORTED_SET];
            kinds.map(|kind| group(kind, content))
        });
        expect_bad(connection, "small:totals", &wrong.collect::<Vec<_>>());
    });
}

#[test]
fn entries_that_are_cut_or_have_a_wrong_size_are_refused() {
    on_connection(|connection| {
        restore(connection, "small:cut", TEXTS_OF_VALKEY, OK);
        let long = "l".repeat(200);
        let mut wrong: Vec<Vec<u8>> = vec![
            b"\x81a\x01".into(),
            b"\x81a\x82".into(),
            b"\x81a".into(),
            b"\xf5\x01".into(),
            b"\xfe\x01".into(),
            with_size_in(2, b"\x81a"),
            with_size_in(1, &[&[0xe0, 200], long.as_bytes()].concat()),
            with_size_in(3, &[&[0xe0, 200], long.as_bytes()].concat()),
            with_size_in(2, &[&[0xe0, 125], &long.as_bytes()[..125]].concat()),
        ];
        let whole: [&[u8]; 9] = [
            b"\x05",
            b"\x83abc",
            b"\xe0\x03abc",
            b"\xf0\x03\x00\x00\x00abc",
            b"\xc1\x00",
            b"\xf1\x00\x01",
            b"\xf2\x00\x00\x01",
            b"\xf3\x00\x00\x00\x01",
            b"\xf4\x00\x00\x00\x00\x00\x00\x00\x01",
        ];
        for entry in whole {
            wrong.extend((1..=entry.len()).map(|length| entry[..length].to_vec()));
        }
        let wrong = wrong
            .into_iter()
            .map(|entry| group(SET, &listpack(&[entry])));
        expect_bad(connection, "small:cut", &wrong.collect::<Vec<_>>());
    });
}

#[test]
fn groups_cut_at_each_byte_are_refused() {
    on_connection(|connection| {
        for (kind, dumped) in [
            (WHOLE_SET, SET_OF_VALKEY),
            (HASH, HASH_OF_VALKEY),
            (SET, TEXTS_OF_VALKEY),
            (SORTED_SET, SORTED_SET_OF_VALKEY),
        ] {
            restore(connection, "small:short", dumped, OK);
            let value = &dumped[..dumped.len() - 10];
            let mut wrong = vec![vec![kind]];
            // Valkey takes the version and the checksum for the last bytes of a text that is cut.
            wrong.extend((1..value.len() - 2).map(|length| value[..length].to_vec()));
            wrong.extend((0..value.len() - 2).map(|length| group(kind, &value[2..][..length])));
            expect_bad(connection, "small:short", &wrong);
        }
    });
}
