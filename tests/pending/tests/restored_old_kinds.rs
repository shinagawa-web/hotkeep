use support::{
    Connection, OK, bulk, exchange, expect_list, expect_members, get, hgetall, on_connection,
    request, run, server_memory,
};

const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const VERSION: u16 = 9;
const TEXT_SCORES: u8 = 3;
const ZIPMAP: u8 = 9;
const LIST: u8 = 10;
const SORTED_SET: u8 = 12;
const HASH: u8 = 13;
const QUICKLIST: u8 = 14;
const STREAM: u8 = 15;
const FAR: i64 = 4000000000000;
const POLYNOMIAL: u64 = 0xad93d23594c935a9;
const NUMBERS: [&str; 20] = [
    "0",
    "1",
    "12",
    "13",
    "-1",
    "127",
    "-128",
    "128",
    "-129",
    "32767",
    "-32768",
    "32768",
    "-32769",
    "8388607",
    "-8388608",
    "8388608",
    "-2147483648",
    "2147483648",
    "9223372036854775807",
    "-9223372036854775808",
];

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn restore(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    let content = [value, &VERSION.to_le_bytes()].concat();
    let sum = checksum(&content).to_le_bytes();
    let dumped = [&content[..], &sum].concat();
    let words = [b"RESTORE", key.as_bytes(), b"0", &dumped, b"REPLACE"];
    exchange(connection, &request(&words), reply);
}

fn expect_bad(connection: &mut Connection, values: &[Vec<u8>]) {
    for (place, value) in values.iter().enumerate() {
        let key = format!("old:bad:{place}");
        restore(connection, &key, value, BAD_DATA);
        run(connection, &format!("EXISTS {key}"), b":0\r\n");
    }
}

fn text(bytes: &[u8]) -> Vec<u8> {
    [&[0x80][..], &(bytes.len() as u32).to_be_bytes(), bytes].concat()
}

fn of_kind(kind: u8, content: &[u8]) -> Vec<u8> {
    [&[kind][..], &text(content)].concat()
}

fn size(size: usize) -> Vec<u8> {
    match size {
        0..254 => vec![size as u8],
        _ => [&[254][..], &(size as u32).to_le_bytes()].concat(),
    }
}

fn number_entry(number: i64) -> Vec<u8> {
    let bytes = number.to_le_bytes();
    let (first, width) = match number {
        0..=12 => (0xf1 + number as u8, 0),
        -0x80..0x80 => (0xfe, 1),
        -0x8000..0x8000 => (0xc0, 2),
        -0x80_0000..0x80_0000 => (0xf0, 3),
        -0x8000_0000..0x8000_0000 => (0xd0, 4),
        _ => (0xe0, 8),
    };
    [&[first], &bytes[..width]].concat()
}

fn entry(value: &str) -> Vec<u8> {
    let number = value.parse::<i64>().ok();
    if let Some(number) = number.filter(|number| number.to_string() == value) {
        return number_entry(number);
    }
    let length = value.len();
    let start = match length {
        0..0x40 => vec![length as u8],
        0x40..0x4000 => (length as u16 | 0x4000).to_be_bytes().into(),
        _ => [&[0x80][..], &(length as u32).to_be_bytes()].concat(),
    };
    [&start, value.as_bytes()].concat()
}

fn ziplist_of(entries: &[Vec<u8>]) -> Vec<u8> {
    let (mut bytes, mut last, mut before) = (vec![], 10, 0);
    for entry in entries {
        last = bytes.len() + 10;
        bytes.extend([size(before), entry.clone()].concat());
        before = bytes.len() + 10 - last;
    }
    with_header(bytes.len() + 11, last, entries.len() as u16, &bytes)
}

fn with_header(total: usize, last: usize, count: u16, entries: &[u8]) -> Vec<u8> {
    let total = (total as u32).to_le_bytes();
    let last = (last as u32).to_le_bytes();
    [&total[..], &last, &count.to_le_bytes(), entries, b"\xff"].concat()
}

fn ziplist(values: &[impl AsRef<str>]) -> Vec<u8> {
    let entries: Vec<_> = values.iter().map(|value| entry(value.as_ref())).collect();
    ziplist_of(&entries)
}

fn quicklist(parts: &[Vec<u8>]) -> Vec<u8> {
    let parts: Vec<_> = parts.iter().map(|part| text(part)).collect();
    [&[QUICKLIST, parts.len() as u8][..], &parts.concat()].concat()
}

fn zipmap(pairs: &[(String, String)], free: u8) -> Vec<u8> {
    let mut bytes = vec![pairs.len().min(254) as u8];
    for (name, value) in pairs {
        bytes.extend([&size(name.len()), name.as_bytes()].concat());
        bytes.extend([&size(value.len()), &[free][..], value.as_bytes()].concat());
        bytes.extend(vec![b'x'; free.into()]);
    }
    bytes.push(0xff);
    bytes
}

fn many_values() -> Vec<String> {
    let lengths = [0, 1, 63, 64, 251, 252, 253, 254, 300, 16383, 16384, 70000];
    let texts = lengths.map(|length| "t".repeat(length));
    let numbers = NUMBERS.map(String::from);
    let words = ["007", "+1", "-0", "1.5", "a b"].map(String::from);
    [&texts[..], &numbers, &words, &texts].concat()
}

fn many_pairs() -> Vec<(String, String)> {
    let values = many_values().into_iter().enumerate();
    let pairs = values.map(|(place, value)| (format!("{place}:{value}"), value));
    pairs.collect()
}

fn flat(pairs: &[(String, String)]) -> Vec<&str> {
    let parts = pairs.iter().flat_map(|(name, value)| [&**name, &**value]);
    parts.collect()
}

#[test]
fn a_list_in_a_ziplist_is_restored() {
    on_connection(|connection| {
        let values = many_values();
        let value = of_kind(LIST, &ziplist(&values));
        restore(connection, "old:list", &value, OK);
        run(connection, "TYPE old:list", b"+list\r\n");
        expect_list(connection, b"old:list", &values);
        run(connection, "RPUSH old:list more", b":50\r\n");
        for number in NUMBERS {
            let value = of_kind(LIST, &ziplist(&[number]));
            restore(connection, "old:number", &value, OK);
            expect_list(connection, b"old:number", &[number]);
        }
    });
}

#[test]
fn a_ziplist_with_other_forms_of_lengths_is_restored() {
    on_connection(|connection| {
        let wide: [&[u8]; 4] = [
            b"\x40\x01a",
            b"\x80\x00\x00\x00\x01b",
            b"\xbf\x00\x00\x00\x01c",
            b"\xe0\x05\x00\x00\x00\x00\x00\x00\x00",
        ];
        let value = of_kind(LIST, &ziplist_of(&wide.map(Vec::from)));
        restore(connection, "old:wide", &value, OK);
        expect_list(connection, b"old:wide", &["a", "b", "c", "5"]);
        let entries = b"\xfe\x00\x00\x00\x00\x01a\xfe\x07\x00\x00\x00\x01b";
        let value = of_kind(LIST, &with_header(25, 17, 2, entries));
        restore(connection, "old:wide", &value, OK);
        expect_list(connection, b"old:wide", &["a", "b"]);
        let value = of_kind(LIST, &with_header(17, 13, u16::MAX, b"\x00\x01a\x03\x01b"));
        restore(connection, "old:wide", &value, OK);
        expect_list(connection, b"old:wide", &["a", "b"]);
    });
}

#[test]
fn a_list_in_several_ziplists_is_restored() {
    on_connection(|connection| {
        let values = many_values();
        let mut parts: Vec<_> = values.chunks(7).map(ziplist).collect();
        restore(connection, "old:quick", &quicklist(&parts), OK);
        expect_list(connection, b"old:quick", &values);
        parts.insert(1, ziplist(&[""; 0]));
        restore(connection, "old:quick", &quicklist(&parts), OK);
        expect_list(connection, b"old:quick", &values);
    });
}

#[test]
fn a_hash_in_a_ziplist_is_restored() {
    on_connection(|connection| {
        let pairs = many_pairs();
        let value = of_kind(HASH, &ziplist(&flat(&pairs)));
        restore(connection, "old:hash", &value, OK);
        hgetall(connection, b"old:hash", &pairs);
        let value = of_kind(HASH, &ziplist(&["7", "300", "-70000", ""]));
        restore(connection, "old:hash", &value, OK);
        hgetall(connection, b"old:hash", &[("7", "300"), ("-70000", "")]);
    });
}

#[test]
fn a_hash_in_a_zipmap_is_restored() {
    on_connection(|connection| {
        let value = b"\x09\x18\x02\x06MKD1G6\x01\x002\x05YNNXK\x04\x00F7TI\xff";
        restore(connection, "old:map", value, OK);
        hgetall(
            connection,
            b"old:map",
            &[("MKD1G6", "2"), ("YNNXK", "F7TI")],
        );
        let pairs = many_pairs();
        for free in [0, 4, 255] {
            let value = of_kind(ZIPMAP, &zipmap(&pairs, free));
            restore(connection, "old:map", &value, OK);
            hgetall(connection, b"old:map", &pairs);
        }
        let pairs: Vec<_> = (0..600)
            .map(|number| (format!("f{number}"), format!("{number}")))
            .collect();
        let value = of_kind(ZIPMAP, &zipmap(&pairs, 0));
        restore(connection, "old:map", &value, OK);
        hgetall(connection, b"old:map", &pairs);
    });
}

fn expect_scores(connection: &mut Connection, key: &str, scores: &[&str]) {
    let line = format!("ZRANGE {key} 0 -1 WITHSCORES");
    connection.send(&request(
        &line.split(' ').map(str::as_bytes).collect::<Vec<_>>(),
    ));
    expect_members(
        connection,
        format!("*{}\r\n", scores.len()).as_bytes(),
        scores,
    );
}

#[test]
fn a_sorted_set_in_a_ziplist_is_restored() {
    on_connection(|connection| {
        let long = "m".repeat(300);
        let parts = [
            "low", "-inf", "7", "-70000", "b", "1.5", &long, "3", "c", "300", "high", "inf",
        ];
        let value = of_kind(SORTED_SET, &ziplist(&parts));
        restore(connection, "old:sorted", &value, OK);
        expect_scores(connection, "old:sorted", &parts);
        run(connection, "ZRANK old:sorted c", b":4\r\n");
    });
}

fn with_scores(pairs: &[(&str, &[u8])]) -> Vec<u8> {
    let entries = pairs
        .iter()
        .map(|(name, score)| [&text(name.as_bytes())[..], score].concat());
    let entries: Vec<_> = entries.collect();
    [&[TEXT_SCORES, pairs.len() as u8][..], &entries.concat()].concat()
}

#[test]
fn a_sorted_set_with_scores_as_text_is_restored() {
    on_connection(|connection| {
        let long = "m".repeat(20000);
        let digits = [&b"\x80"[..], &[b'0'; 125], b"2.5"].concat();
        let value = with_scores(&[
            ("high", b"\xfe"),
            ("c", b"\x1217.100000000000001"),
            ("b", &digits),
            (&long, b"\x0217"),
            ("a", b"\x04-1.5"),
            ("e", b"\x051e-05"),
            ("low", b"\xff"),
        ]);
        restore(connection, "old:scores", &value, OK);
        let parts = [
            "low", "-inf", "a", "-1.5", "e", "0.00001", "b", "2.5", &long, "17", "c", "17.1",
            "high", "inf",
        ];
        expect_scores(connection, "old:scores", &parts);
        run(connection, "ZSCORE old:scores a", &bulk(b"-1.5"));
    });
}

#[test]
fn ziplists_that_are_wrong_are_refused() {
    on_connection(|connection| {
        let right = b"\x00\x01a\x03\x01b";
        let value = of_kind(LIST, &with_header(17, 13, 2, right));
        restore(connection, "old:right", &value, OK);
        let mut wrong = vec![
            with_header(16, 13, 2, right),
            with_header(u32::MAX as usize, 13, 2, right),
            with_header(17, 10, 2, right),
            with_header(17, 16, 2, right),
            with_header(17, u32::MAX as usize, 2, right),
            with_header(17, 13, 1, right),
            with_header(17, 13, 3, right),
            with_header(17, 13, u16::MAX - 1, right),
            with_header(17, 13, 2, b"\x01\x01a\x03\x01b"),
            with_header(17, 13, 2, b"\x00\x01a\x04\x01b"),
            with_header(21, 13, 2, b"\x00\x01a\xfe\x00\x00\x00\x03\x01b"),
            with_header(14, 10, 1, b"\xff\x01a"),
            with_header(14, 10, 1, b"\x00\x02a"),
            with_header(14, 10, 1, b"\x00\x7fa"),
            with_header(18, 10, 1, b"\x00\x80\xff\xff\xff\xffa"),
            with_header(12, 10, 1, b"\xfe"),
            with_header(12, 10, 1, b"\x00"),
            ziplist(&[""; 0]),
            vec![],
        ];
        let whole = with_header(17, 13, 2, right);
        wrong.push([&whole[..16], b"\xfe"].concat());
        wrong.extend((1..whole.len()).map(|length| whole[..length].to_vec()));
        for first in [0xc1, 0xcf, 0xd1, 0xdf, 0xe1, 0xef, 0xff] {
            wrong.push(ziplist_of(&[vec![first, 1, 2, 3, 4, 5, 6, 7, 8]]));
        }
        for first in [0x40, 0x80, 0xc0, 0xd0, 0xe0, 0xf0, 0xfe] {
            wrong.push(ziplist_of(&[vec![first]]));
        }
        let quick = wrong
            .iter()
            .map(|part| quicklist(std::slice::from_ref(part)));
        let quick: Vec<_> = quick.collect();
        expect_bad(connection, &quick);
        let wrong: Vec<_> = wrong.iter().map(|content| of_kind(LIST, content)).collect();
        expect_bad(connection, &wrong);
        expect_bad(connection, &[vec![QUICKLIST, 0], vec![QUICKLIST, 2, 1]]);
    });
}

#[test]
fn hashes_and_sorted_sets_that_are_wrong_are_refused() {
    on_connection(|connection| {
        for kind in [HASH, SORTED_SET] {
            let wrong: [&[&str]; 4] = [&[], &["a"], &["a", "1", "b"], &["a", "1", "a", "2"]];
            expect_bad(
                connection,
                &wrong.map(|parts| of_kind(kind, &ziplist(parts))),
            );
        }
        let wrong = of_kind(SORTED_SET, &ziplist(&["a", "nan"]));
        expect_bad(connection, &[wrong]);
        let one: [(&str, &[u8]); 2] = [("a", b"\x011"), ("a", b"\x012")];
        expect_bad(
            connection,
            &[
                with_scores(&[]),
                with_scores(&one),
                with_scores(&[("a", b"\xfd")]),
                with_scores(&[("a", b"\x00")]),
                with_scores(&[("a", b"\x01x")]),
                with_scores(&[("a", b"\x03nan")]),
                with_scores(&[("a", b"\xfc1")]),
            ],
        );
    });
}

#[test]
fn zipmaps_that_are_wrong_are_refused() {
    on_connection(|connection| {
        restore(
            connection,
            "old:right",
            &of_kind(ZIPMAP, b"\x01\x01a\x01\x00b\xff"),
            OK,
        );
        let wrong: [&[u8]; 20] = [
            b"",
            b"\x01",
            b"\xff",
            b"\x00\xff",
            b"\xfe\xff",
            b"\x00\x01a\x01\x00b\xff",
            b"\x02\x01a\x01\x00b\xff",
            b"\xfd\x01a\x01\x00b\xff",
            b"\x01\x01a\x01\x00b",
            b"\x01\x01a\x01\x00b\xfe",
            b"\x01\x01a\x01\x00b\x01",
            b"\x01\x01a\x01\x02bx\xff",
            b"\x01\x01a\x01\xffb\xff",
            b"\x01\x01a\x01\xff",
            b"\x01\x01a\xff",
            b"\x01\x05a\x01\x00b\xff",
            b"\x01\xfe\x01\x00\xff",
            b"\x01\xfe\xff\xff\xff\xffa\x01\x00b\xff",
            b"\x02\x01a\x01\x00b\x01a\x01\x00c\xff",
            b"\x01\x01a\x01\x00b\xffmore",
        ];
        expect_bad(connection, &wrong.map(|content| of_kind(ZIPMAP, content)));
    });
}

#[test]
fn sizes_that_are_too_large_take_no_memory() {
    on_connection(|connection| {
        let before = server_memory();
        let length = b"\x80\xff\xff\xff\xff";
        let mut wrong = vec![[&[QUICKLIST], &length[..], &text(&ziplist(&["a"]))].concat()];
        // Valkey takes the memory for a sorted set of 2^32 members.
        wrong.push(b"\x03\x7f\xff\x01a\x011".to_vec());
        for kind in [ZIPMAP, LIST, SORTED_SET, HASH] {
            wrong.push([&[kind], &length[..], b"a"].concat());
        }
        let count = u32::MAX as usize;
        let entries = b"\x00\x80\xff\xff\xff\xf0a";
        wrong.push(of_kind(LIST, &with_header(count, 10, 1, entries)));
        wrong.push(of_kind(LIST, &with_header(18, 10, 1, entries)));
        wrong.push(of_kind(ZIPMAP, b"\x01\x01a\xfe\xff\xff\xff\xf0\x00b\xff"));
        expect_bad(connection, &wrong);
        let taken = server_memory().saturating_sub(before);
        assert!(taken < 64 * 1024 * 1024, "{taken} bytes more");
        get(connection, b"old:none", b"$-1\r\n");
    });
}

fn lines(text: &str) -> Vec<u8> {
    let lines = text.split(' ').map(|line| format!("{line}\r\n"));
    lines.collect::<String>().into_bytes()
}

fn id(time: u64, sequence: u64) -> Vec<u8> {
    [time.to_be_bytes(), sequence.to_be_bytes()].concat()
}

fn part(part: &str) -> Vec<u8> {
    let entry = match part.parse::<i16>() {
        Ok(number) => [&[0xf1][..], &number.to_le_bytes()].concat(),
        Err(_) => [&[0x80 | part.len() as u8], part.as_bytes()].concat(),
    };
    [&entry[..], &[entry.len() as u8]].concat()
}

fn stream(parts: &str, rest: &[u8], groups: &[Vec<u8>]) -> Vec<u8> {
    let parts: Vec<_> = parts.split(' ').map(part).collect();
    let entries = parts.concat();
    let total = (entries.len() as u32 + 7).to_le_bytes();
    let count = (parts.len() as u16).to_le_bytes();
    let listpack = [&total[..], &count, &entries, b"\xff"].concat();
    let node = [text(&id(1, 1)), text(&listpack)].concat();
    let count = [groups.len() as u8];
    [&[STREAM, 1], &node[..], rest, &count, &groups.concat()].concat()
}

fn group(name: &str, last: &[u8], rest: &[u8]) -> Vec<u8> {
    [&text(name.as_bytes())[..], last, rest].concat()
}

fn one_waits() -> Vec<u8> {
    let far = FAR.to_le_bytes();
    let pending = [&b"\x01"[..], &id(1, 1), &far, b"\x03"].concat();
    [&pending[..], b"\x01\x01c", &far, b"\x01", &id(1, 1)].concat()
}

const THREE: &str = "3 0 1 f 0 2 0 0 v 4 2 1 0 300 4 2 2 0 x 4";

#[test]
fn a_stream_of_the_first_version_is_restored() {
    on_connection(|connection| {
        let groups = [
            group("a", b"\x01\x01", &one_waits()),
            group("b", b"\x00\x00", b"\x00\x00"),
            group("c", b"\x02\x01", b"\x00\x00"),
            group("d", b"\x03\x01", b"\x00\x00"),
        ];
        let value = stream(THREE, b"\x03\x03\x01", &groups);
        restore(connection, "old:stream", &value, OK);
        let entries = "*3 *2 $3 1-1 *2 $1 f $1 v *2 $3 2-1 *2 $1 f $3 300 *2 $3 3-1 *2 $1 f $1 x";
        run(connection, "XRANGE old:stream - +", &lines(entries));
        let waiting = lines("*1 *4 $3 1-1 $1 c :0 :3");
        run(connection, "XPENDING old:stream a - + 9", &waiting);
        run(
            connection,
            "XINFO GROUPS old:stream",
            &lines(
                "*4 *12 $4 name $1 a $9 consumers :1 $7 pending :1 \
                 $17 last-delivered-id $3 1-1 $12 entries-read :1 $3 lag :2 \
                 *12 $4 name $1 b $9 consumers :0 $7 pending :0 \
                 $17 last-delivered-id $3 0-0 $12 entries-read :0 $3 lag :3 \
                 *12 $4 name $1 c $9 consumers :0 $7 pending :0 \
                 $17 last-delivered-id $3 2-1 $12 entries-read $-1 $3 lag $-1 \
                 *12 $4 name $1 d $9 consumers :0 $7 pending :0 \
                 $17 last-delivered-id $3 3-1 $12 entries-read :3 $3 lag :0",
            ),
        );
        run(
            connection,
            "XINFO STREAM old:stream FULL COUNT 1",
            &lines(&format!(
                "*18 $6 length :3 $15 radix-tree-keys :1 $16 radix-tree-nodes :2 \
                 $17 last-generated-id $3 3-1 $20 max-deleted-entry-id $3 0-0 \
                 $13 entries-added :3 $23 recorded-first-entry-id $3 1-1 \
                 $7 entries *1 *2 $3 1-1 *2 $1 f $1 v $6 groups *4 \
                 *14 $4 name $1 a $17 last-delivered-id $3 1-1 $12 entries-read :1 \
                 $3 lag :2 $9 pel-count :1 $7 pending *1 *4 $3 1-1 $1 c :{FAR} :3 \
                 $9 consumers *1 *10 $4 name $1 c $9 seen-time :{FAR} $11 active-time :{FAR} \
                 $9 pel-count :1 $7 pending *1 *3 $3 1-1 :{FAR} :3 \
                 *14 $4 name $1 b $17 last-delivered-id $3 0-0 $12 entries-read :0 \
                 $3 lag :3 $9 pel-count :0 $7 pending *0 $9 consumers *0 \
                 *14 $4 name $1 c $17 last-delivered-id $3 2-1 $12 entries-read $-1 \
                 $3 lag $-1 $9 pel-count :0 $7 pending *0 $9 consumers *0 \
                 *14 $4 name $1 d $17 last-delivered-id $3 3-1 $12 entries-read :3 \
                 $3 lag :0 $9 pel-count :0 $7 pending *0 $9 consumers *0"
            )),
        );
        run(connection, "XADD old:stream 3-* f y", &bulk(b"3-2"));
        run(connection, "XACK old:stream a 1-1", b":1\r\n");
    });
}

#[test]
fn an_empty_stream_of_the_first_version_is_restored() {
    on_connection(|connection| {
        let value = b"\x0f\x00\x00\x05\x01\x01\x01g\x04\x01\x00\x00";
        restore(connection, "old:emptied", value, OK);
        run(connection, "XLEN old:emptied", b":0\r\n");
        let groups = "*1 *12 $4 name $1 g $9 consumers :0 $7 pending :0 \
            $17 last-delivered-id $3 4-1 $12 entries-read :0 $3 lag :0";
        run(connection, "XINFO GROUPS old:emptied", &lines(groups));
        run(connection, "XADD old:emptied 5-* f v", &bulk(b"5-2"));
    });
}

#[test]
fn streams_of_the_first_version_that_are_wrong_are_refused() {
    on_connection(|connection| {
        let none = group("a", b"\x01\x01", b"\x00\x00");
        let waiting = &one_waits();
        let without_owner = [&waiting[..26], b"\x00"].concat();
        let wrong = [
            stream(THREE, b"\x02\x03\x01", &[]),
            stream("3 0 1 f 0 2 0 0 v 4", b"\x01\x01\x01", &[]),
            stream(THREE, b"\x03\x03\x01", &[none.clone(), none]),
            stream(
                THREE,
                b"\x03\x03\x01",
                &[group("a", b"\x01\x01", &without_owner)],
            ),
            stream(
                THREE,
                b"\x03\x03\x01",
                &[group("a", b"\x01\x01", &waiting[26..])],
            ),
            b"\x0f\x80\xff\xff\xff\xff\x01a".to_vec(),
        ];
        expect_bad(connection, &wrong);
        let whole = stream(THREE, b"\x03\x03\x01", &[group("a", b"\x01\x01", waiting)]);
        restore(connection, "old:whole", &whole, OK);
        // Valkey takes the version and the checksum for the last bytes of a value that is cut.
        let length = stream(THREE, b"\x03\x03\x01", &[]).len();
        let cut = (1..length - 2).map(|length| whole[..length].to_vec());
        expect_bad(connection, &cut.collect::<Vec<_>>());
    });
}
