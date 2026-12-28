use std::collections::BTreeMap;
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_seconds_left, key, on_connection,
    request, run,
};

type Member = (String, &'static str);
type Scores = BTreeMap<Vec<u8>, Vec<u8>>;

const EMPTY: &[u8] = b"*0\r\n";
const NOTHING_FOUND: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const MOST_STEPS: usize = 100_000;
const SIZES: [usize; 3] = [10, 60, 600];
const SCORES: [&str; 10] = [
    "-inf", "-2.5", "-1", "0", "0.5", "1", "2", "3.5", "1000", "inf",
];
const WRITTEN: [&str; 14] = [
    "-inf",
    "-1e+20",
    "-2.5",
    "-0.00001",
    "0",
    "1e-7",
    "0.00001",
    "0.5",
    "3.14159",
    "1234567.891",
    "123456789012",
    "1e+20",
    "1.5e+25",
    "inf",
];
const WRITTEN_BY_LARGE_ZSCAN: [&str; 8] = [
    "-inf",
    "-1e+20",
    "-2.5",
    "0",
    "0.5",
    "123456789012",
    "1e+20",
    "inf",
];
const RANGES: [(&str, usize, usize); 18] = [
    ("+inf -inf", 0, 10),
    ("inf -Infinity", 0, 10),
    ("(+inf (-inf", 1, 9),
    ("(inf -inf", 0, 9),
    ("inf (-inf", 1, 10),
    ("inf inf", 9, 10),
    ("-inf -inf", 0, 1),
    ("(inf inf", 0, 0),
    ("-inf +inf", 0, 0),
    ("0 1", 0, 0),
    ("0 -inf", 0, 4),
    ("inf 1", 5, 10),
    ("0 (-2.5", 2, 4),
    ("(0 -2.5", 1, 3),
    ("1 1", 5, 6),
    ("1 (1", 0, 0),
    ("(1 1", 0, 0),
    ("0.9 0.6", 0, 0),
];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn fill(connection: &mut Connection, key: &str, size: usize) -> Vec<Member> {
    let members: Vec<_> = (0..size)
        .map(|number| (format!("m{number:03}"), SCORES[number * 10 / size]))
        .collect();
    let mut line = format!("ZADD {key}");
    for (member, score) in members.iter().rev() {
        line += &format!(" {score} {member}");
    }
    run(connection, &line, &number(size));
    members
}

fn with_scores<'a>(members: impl IntoIterator<Item = &'a Member>) -> Vec<u8> {
    let words: Vec<_> = members
        .into_iter()
        .flat_map(|(member, score)| [member.as_str(), score])
        .collect();
    array(&words)
}

fn expect_all(connection: &mut Connection, key: &str, left: &[Member], removed: &[Member]) {
    let range = format!("ZRANGE {key} 0 -1 WITHSCORES");
    run(connection, &range, &with_scores(left));
    run(connection, &format!("ZCARD {key}"), &number(left.len()));
    let exists = number(usize::from(!left.is_empty()));
    run(connection, &format!("EXISTS {key}"), &exists);
    let (mut requests, mut replies) = (Vec::new(), Vec::new());
    for (rank, (member, score)) in left.iter().rev().enumerate() {
        requests.extend(words(&format!("ZREVRANK {key} {member}")));
        replies.extend(number(rank));
        requests.extend(words(&format!("ZSCORE {key} {member}")));
        replies.extend(bulk(score.as_bytes()));
    }
    for (member, _) in removed {
        requests.extend(words(&format!("ZREVRANK {key} {member}")));
        replies.extend(MISSING);
    }
    exchange(connection, &requests, &replies);
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn read_length(connection: &mut Connection, kind: u8) -> usize {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    assert!(line[0] == kind, "received \"{}\"", line.escape_ascii());
    let digits = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn read_bulk(connection: &mut Connection) -> Vec<u8> {
    let length = read_length(connection, b'$');
    let mut bulk = connection.receive_exactly(length + 2);
    bulk.truncate(length);
    bulk
}

type Found = Vec<(Vec<u8>, Vec<u8>)>;

fn zscan(connection: &mut Connection, key: &str, cursor: &[u8], options: &str) -> (Vec<u8>, Found) {
    let mut arguments = vec![b"ZSCAN", key.as_bytes(), cursor];
    arguments.extend(options.split_whitespace().map(str::as_bytes));
    connection.send(&request(&arguments));
    assert_eq!(read_length(connection, b'*'), 2);
    let cursor = read_bulk(connection);
    let count = read_length(connection, b'*');
    assert!(count.is_multiple_of(2), "a member without a score");
    let found = (0..count / 2)
        .map(|_| (read_bulk(connection), read_bulk(connection)))
        .collect();
    (cursor, found)
}

fn walk_from(connection: &mut Connection, key: &str, start: &[u8], options: &str) -> Found {
    let mut cursor = start.to_vec();
    let mut all = Vec::new();
    for _ in 0..MOST_STEPS {
        let (next, found) = zscan(connection, key, &cursor, options);
        all.extend(found);
        if next == b"0" {
            return all;
        }
        cursor = next;
    }
    panic!("the walk does not end");
}

fn walk(connection: &mut Connection, key: &str, options: &str) -> Scores {
    walk_from(connection, key, b"0", options)
        .into_iter()
        .collect()
}

fn scores(name: &str, count: usize) -> Scores {
    (0..count)
        .map(|number| (key(name, number), (number % 100).to_string().into_bytes()))
        .collect()
}

fn add(connection: &mut Connection, key: &str, members: &Scores) {
    let mut arguments = vec![b"ZADD", key.as_bytes()];
    for (member, score) in members {
        arguments.extend([score.as_slice(), member]);
    }
    exchange(connection, &request(&arguments), &number(members.len()));
}

fn remove(connection: &mut Connection, key: &str, members: &Scores) {
    let mut arguments = vec![b"ZREM", key.as_bytes()];
    arguments.extend(members.keys().map(Vec::as_slice));
    exchange(connection, &request(&arguments), &number(members.len()));
}

#[test]
fn missing_key() {
    check(&[
        ("ZPOPMIN ends-missing", EMPTY),
        ("ZPOPMAX ends-missing", EMPTY),
        ("ZPOPMIN ends-missing 0", EMPTY),
        ("ZPOPMAX ends-missing 5", EMPTY),
        ("ZREVRANK ends-missing a", MISSING),
        ("ZMSCORE ends-missing a", b"*1\r\n$-1\r\n"),
        ("ZMSCORE ends-missing a b", b"*2\r\n$-1\r\n$-1\r\n"),
        ("ZREVRANGEBYSCORE ends-missing inf -inf", EMPTY),
        (
            "ZREVRANGEBYSCORE ends-missing inf -inf WITHSCORES LIMIT 0 5",
            EMPTY,
        ),
        ("ZREMRANGEBYRANK ends-missing 0 -1", b":0\r\n"),
        ("ZSCAN ends-missing 0", NOTHING_FOUND),
        ("ZSCAN ends-missing 77 COUNT 5 MATCH a", NOTHING_FOUND),
        ("EXISTS ends-missing", b":0\r\n"),
    ]);
}

#[test]
fn pops_with_and_without_a_count() {
    on_connection(|connection| {
        for size in SIZES {
            for command in ["ZPOPMIN", "ZPOPMAX"] {
                let key = format!("ends-pop-{command}-{size}");
                let mut left = fill(connection, &key, size);
                let mut removed = Vec::new();
                for (count, taken) in [
                    ("", 1),
                    (" 0", 0),
                    (" 1", 1),
                    (" 3", 3),
                    ("", 1),
                    (LARGEST, size - 6),
                    ("", 0),
                    (" 2", 0),
                ] {
                    let line = format!("{command} {key} {count}");
                    let mut popped: Vec<_> = if command == "ZPOPMIN" {
                        left.drain(..taken).collect()
                    } else {
                        left.drain(left.len() - taken..).rev().collect()
                    };
                    exchange(connection, &words(&line), &with_scores(&popped));
                    removed.append(&mut popped);
                    expect_all(connection, &key, &left, &removed);
                }
            }
        }
    });
}

#[test]
fn pops_of_exactly_all_and_of_more() {
    on_connection(|connection| {
        for size in SIZES {
            for more in [0, 1] {
                for command in ["ZPOPMIN", "ZPOPMAX"] {
                    let key = format!("ends-all-{command}-{size}-{more}");
                    let mut members = fill(connection, &key, size);
                    if command == "ZPOPMAX" {
                        members.reverse();
                    }
                    run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
                    let line = format!("{command} {key} {}", size + more);
                    run(connection, &line, &with_scores(&members));
                    run(connection, &format!("TTL {key}"), b":-2\r\n");
                    expect_all(connection, &key, &[], &members);
                    run(connection, &format!("SET {key} value NX"), OK);
                }
            }
        }
    });
}

#[test]
fn pops_of_equal_scores() {
    check(&[
        (
            "ZADD ends-equal 1 b 1 a 1 B 1 aa 0 z 2 A 1 10 1 9",
            b":8\r\n",
        ),
        ("ZPOPMIN ends-equal 3", &words("z 0 10 1 9 1")),
        ("ZPOPMAX ends-equal 2", &words("A 2 b 1")),
        ("ZPOPMAX ends-equal", &words("aa 1")),
        ("ZPOPMIN ends-equal", &words("B 1")),
        ("ZRANGE ends-equal 0 -1", &words("a")),
    ]);
}

#[test]
fn an_empty_member_with_score_0() {
    on_connection(|connection| {
        for command in ["ZPOPMIN", "ZPOPMAX"] {
            for line in [
                format!("{command} ends-empty"),
                format!("{command} ends-empty 1"),
            ] {
                run(connection, "ZADD ends-empty 0 ", b":1\r\n");
                run(connection, "ZREVRANK ends-empty ", b":0\r\n");
                run(connection, "ZMSCORE ends-empty ", &words("0"));
                run(connection, "ZREVRANGEBYSCORE ends-empty 0 0", &array(&[""]));
                assert_eq!(
                    walk(connection, "ends-empty", ""),
                    Scores::from([(b"".to_vec(), b"0".to_vec())])
                );
                run(connection, &line, &array(&["", "0"]));
                run(connection, "EXISTS ends-empty", b":0\r\n");
            }
        }
    });
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("ZADD ends-hello -inf a 2.5 b 3 c 4 d inf e", &b":5\r\n"[..]),
            ("ZREVRANK ends-hello a", b":4\r\n"),
            ("ZREVRANK ends-hello x", b"_\r\n"),
            ("ZREVRANK ends-hello-none x", b"_\r\n"),
            ("ZMSCORE ends-hello b x a", b"*3\r\n,2.5\r\n_\r\n,-inf\r\n"),
            ("ZMSCORE ends-hello-none x", b"*1\r\n_\r\n"),
            ("ZREVRANGEBYSCORE ends-hello 3 2", &words("c b")),
            (
                "ZREVRANGEBYSCORE ends-hello 3 2 WITHSCORES",
                b"*2\r\n*2\r\n$1\r\nc\r\n,3\r\n*2\r\n$1\r\nb\r\n,2.5\r\n",
            ),
            ("ZREVRANGEBYSCORE ends-hello 2 3 WITHSCORES", EMPTY),
            ("ZPOPMIN ends-hello", b"*2\r\n$1\r\na\r\n,-inf\r\n"),
            ("ZPOPMIN ends-hello 0", EMPTY),
            ("ZPOPMIN ends-hello 1", b"*1\r\n*2\r\n$1\r\nb\r\n,2.5\r\n"),
            ("ZPOPMAX ends-hello", b"*2\r\n$1\r\ne\r\n,inf\r\n"),
            (
                "ZPOPMAX ends-hello 9",
                b"*2\r\n*2\r\n$1\r\nd\r\n,4\r\n*2\r\n$1\r\nc\r\n,3\r\n",
            ),
            ("ZPOPMAX ends-hello", EMPTY),
            ("ZPOPMAX ends-hello 2", EMPTY),
            ("ZADD ends-hello 1.5 a", b":1\r\n"),
            (
                "ZSCAN ends-hello 0",
                b"*2\r\n$1\r\n0\r\n*2\r\n$1\r\na\r\n$3\r\n1.5\r\n",
            ),
            ("ZREMRANGEBYRANK ends-hello 0 0", b":1\r\n"),
            ("ZSCAN ends-hello 0", NOTHING_FOUND),
        ] {
            run(connection, line, reply);
        }
        let expected = scores("m", 1000);
        add(connection, "ends-hello-large", &expected);
        assert!(walk(connection, "ends-hello-large", "") == expected);
    });
}

#[test]
fn the_expiry_is_kept() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("ends-expiry-{size}");
            let members = fill(connection, &key, size);
            run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
            for (line, reply) in [
                (format!("ZPOPMIN {key}"), with_scores(&members[..1])),
                (
                    format!("ZPOPMAX {key} 1"),
                    with_scores(&members[size - 1..]),
                ),
                (format!("ZPOPMIN {key} 0"), EMPTY.into()),
                (format!("ZREMRANGEBYRANK {key} 1 2"), number(2)),
                (format!("ZREMRANGEBYRANK {key} 5000 6000"), number(0)),
            ] {
                run(connection, &line, &reply);
                expect_seconds_left(connection, &key, 5000);
            }
        }
    });
}

#[test]
fn zmscore() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("ends-scores-{size}");
            let members = fill(connection, &key, size);
            let mut line = format!("ZMSCORE {key}");
            let mut reply = format!("*{}\r\n", 2 * size + 1).into_bytes();
            for (member, score) in members.iter().rev() {
                line += &format!(" {member} x{member}");
                reply.extend(bulk(score.as_bytes()));
                reply.extend(MISSING);
            }
            line += " m000";
            reply.extend(bulk(b"-inf"));
            run(connection, &line, &reply);
            let one_missing = format!("ZMSCORE {key} none");
            run(connection, &one_missing, b"*1\r\n$-1\r\n");
        }
    });
}

#[test]
fn zrevrank_with_equal_scores() {
    check(&[
        ("ZADD ends-rank 1 a 1 b 1 c 0 z 5 y", b":5\r\n"),
        ("ZREVRANK ends-rank y", b":0\r\n"),
        ("ZREVRANK ends-rank c", b":1\r\n"),
        ("ZREVRANK ends-rank a", b":3\r\n"),
        ("ZREVRANK ends-rank z", b":4\r\n"),
        ("ZREVRANK ends-rank Z", MISSING),
        ("ZADD ends-rank 9 z", b":0\r\n"),
        ("ZREVRANK ends-rank z", b":0\r\n"),
        ("ZREVRANK ends-rank a", b":4\r\n"),
    ]);
}

#[test]
fn zrevrangebyscore() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("ends-range-{size}");
            let members = fill(connection, &key, size);
            for (range, from, to) in RANGES {
                let found = &members[from * size / 10..to * size / 10];
                let names: Vec<_> = found.iter().rev().map(|(member, _)| member).collect();
                let line = format!("ZREVRANGEBYSCORE {key} {range}");
                run(connection, &line, &array(&names));
                let line = format!("{line} WITHSCORES");
                run(connection, &line, &with_scores(found.iter().rev()));
            }
        }
    });
}

#[test]
fn limits_of_zrevrangebyscore() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("ends-limit-{size}");
            let mut found = fill(connection, &key, size);
            found.truncate(size * 9 / 10);
            found.drain(..size / 10);
            found.reverse();
            let all = found.len();
            for (offset, count, from, to) in [
                ("0", "3", 0, 3),
                ("2", "4", 2, 6),
                ("0", "0", 0, 0),
                ("3", "0", 0, 0),
                ("5", "-1", 5, all),
                ("0", "-7", 0, all),
                ("5", SMALLEST, 5, all),
                ("-1", "2", 0, 0),
                ("-1", "-1", 0, 0),
                (SMALLEST, "1", 0, 0),
                ("1", "5000", 1, all),
                ("1", LARGEST, 1, all),
                ("5000", "1", 0, 0),
                (LARGEST, LARGEST, 0, 0),
                (LARGEST, "-1", 0, 0),
            ] {
                let range = &found[from..to];
                let names: Vec<_> = range.iter().map(|(member, _)| member).collect();
                let line = format!("ZREVRANGEBYSCORE {key} (inf -2.5 LIMIT {offset} {count}");
                run(connection, &line, &array(&names));
                run(
                    connection,
                    &format!("{line} WITHSCORES"),
                    &with_scores(range),
                );
            }
            let last = format!("ZREVRANGEBYSCORE {key} (inf -2.5 LIMIT {} 5", all - 1);
            run(connection, &last, &array(&[&found[all - 1].0]));
            let after = format!("ZREVRANGEBYSCORE {key} (inf -2.5 LIMIT {all} 5");
            run(connection, &after, EMPTY);
            let reversed = format!("ZREVRANGEBYSCORE {key} -2.5 inf LIMIT 0 5");
            run(connection, &reversed, EMPTY);
        }
    });
}

#[test]
fn options_in_any_order_repeated_and_in_small_letters() {
    check(&[
        ("ZADD ends-options 1 a 2 b 3 c", b":3\r\n"),
        (
            "zrevrangebyscore ends-options INF -INF withscores limit 1 1",
            &words("b 2"),
        ),
        (
            "ZRevRangeByScore ends-options 3 1 Limit 0 1 WithScores LIMIT 1 2 WITHSCORES",
            &words("b 2 a 1"),
        ),
        ("zrevrank ends-options a", b":2\r\n"),
        ("zmscore ends-options a", &words("1")),
        (
            "zscan ends-options 0 match a count 5 MATCH c Count 50",
            b"*2\r\n$1\r\n0\r\n*2\r\n$1\r\nc\r\n$1\r\n3\r\n",
        ),
        ("zpopmin ends-options", &words("a 1")),
        ("zPopMax ends-options 1", &words("c 3")),
        ("zremrangebyrank ends-options 0 0", b":1\r\n"),
    ]);
}

#[test]
fn zremrangebyrank() {
    on_connection(|connection| {
        for size in SIZES {
            for (position, (start, stop, from, to)) in [
                ("0", "0", 0, 1),
                ("0", "2", 0, 3),
                ("4", "6", 4, 7),
                ("-1", "-1", size - 1, size),
                ("-3", "-1", size - 3, size),
                ("-6", "-5", size - 6, size - 4),
                ("2", "-3", 2, size - 2),
                ("0", "-1", 0, size),
                ("-5000", "1", 0, 2),
                ("6", "5000", 6, size),
                (SMALLEST, LARGEST, 0, size),
                ("5", "4", 0, 0),
                ("-1", "-2", 0, 0),
                ("-1", "0", 0, 0),
                ("5000", "6000", 0, 0),
                ("-6000", "-5000", 0, 0),
                (LARGEST, SMALLEST, 0, 0),
            ]
            .into_iter()
            .enumerate()
            {
                let key = format!("ends-remove-{size}-{position}");
                let mut left = fill(connection, &key, size);
                let removed: Vec<_> = left.drain(from..to).collect();
                let line = format!("ZREMRANGEBYRANK {key} {start} {stop}");
                run(connection, &line, &number(removed.len()));
                expect_all(connection, &key, &left, &removed);
            }
        }
    });
}

#[test]
fn a_large_set_shrinks_and_grows_again() {
    on_connection(|connection| {
        let mut left = fill(connection, "ends-shrink", 600);
        let mut removed: Vec<_> = left.drain(5..595).collect();
        run(connection, "ZREMRANGEBYRANK ends-shrink 5 -6", b":590\r\n");
        expect_all(connection, "ends-shrink", &left, &removed);
        removed.push(left.remove(0));
        run(connection, "ZPOPMIN ends-shrink", &words("m000 -inf"));
        removed.push(left.pop().unwrap());
        run(connection, "ZPOPMAX ends-shrink", &words("m599 inf"));
        expect_all(connection, "ends-shrink", &left, &removed);
        run(connection, "ZREMRANGEBYRANK ends-shrink 0 -1", b":8\r\n");
        let members = fill(connection, "ends-shrink", 600);
        expect_all(connection, "ends-shrink", &members, &[]);
    });
}

#[test]
fn how_scores_are_written() {
    on_connection(|connection| {
        for (key, filler) in [("ends-written-small", 0), ("ends-written-large", 500)] {
            let members: Vec<_> = WRITTEN
                .iter()
                .enumerate()
                .map(|(number, score)| (format!("w{number:02}"), *score))
                .collect();
            for (member, score) in &members {
                run(
                    connection,
                    &format!("ZADD {key} {score} {member}"),
                    b":1\r\n",
                );
            }
            if filler > 0 {
                add(connection, key, &scores("filler", filler));
            }
            let names: Vec<_> = members.iter().map(|(member, _)| member.as_str()).collect();
            let line = format!("ZMSCORE {key} {}", names.join(" "));
            run(connection, &line, &array(&WRITTEN));
            let expected: Scores = members
                .iter()
                .filter(|(_, score)| filler == 0 || WRITTEN_BY_LARGE_ZSCAN.contains(score))
                .map(|(member, score)| (member.clone().into_bytes(), score.as_bytes().to_vec()))
                .collect();
            let mut found = walk(connection, key, "MATCH w*");
            assert_eq!(found.len(), WRITTEN.len());
            found.retain(|member, _| expected.contains_key(member));
            assert_eq!(found, expected);
            let line = format!("ZREVRANGEBYSCORE {key} inf 1e5 WITHSCORES");
            run(connection, &line, &with_scores(members[9..].iter().rev()));
            let line = format!("ZPOPMAX {key} 5");
            run(connection, &line, &with_scores(members[9..].iter().rev()));
            let line = format!("ZPOPMIN {key} 4");
            run(connection, &line, &with_scores(&members[..4]));
        }
    });
}

#[test]
fn zscan_of_a_small_set_gives_each_member_once() {
    on_connection(|connection| {
        let expected = scores("m", 10);
        add(connection, "ends-scan-small", &expected);
        for options in ["", "COUNT 1", "COUNT 3", "COUNT 1000000", "MATCH m:*"] {
            let mut found = walk_from(connection, "ends-scan-small", b"0", options);
            found.sort();
            assert!(found.into_iter().eq(expected.clone()), "{options}");
        }
    });
}

#[test]
fn zscan_of_a_large_set_gives_every_member() {
    on_connection(|connection| {
        let expected = scores("m", 5000);
        add(connection, "ends-scan-large", &expected);
        for options in ["", "COUNT 1", "COUNT 700", "COUNT 9223372036854775807"] {
            assert!(
                walk(connection, "ends-scan-large", options) == expected,
                "{options}"
            );
        }
    });
}

#[test]
fn zscan_with_patterns() {
    on_connection(|connection| {
        run(
            connection,
            "ZADD ends-pattern 1 a 2 b 3 ab 4 a*c 5 [d]",
            b":5\r\n",
        );
        for _ in 0..2 {
            for (pattern, expected) in [
                ("a", &["a"][..]),
                ("a*", &["a", "a*c", "ab"]),
                ("?", &["a", "b"]),
                ("[^a]", &["b"]),
                ("a\\*c", &["a*c"]),
                ("\\[d\\]", &["[d]"]),
                ("1", &[]),
            ] {
                let found = walk(connection, "ends-pattern", &format!("MATCH {pattern}"));
                let expected = expected.iter().map(|name| name.as_bytes());
                assert!(found.keys().eq(expected), "{pattern}");
            }
            if walk(connection, "ends-pattern", "").len() == 5 {
                add(connection, "ends-pattern", &scores("filler", 2000));
            }
        }
    });
}

#[test]
fn zscan_with_cursors_never_given_out() {
    on_connection(|connection| {
        for (key, count) in [("ends-cursor-small", 10), ("ends-cursor-large", 2000)] {
            let expected = scores("m", count);
            add(connection, key, &expected);
            for cursor in ["1", "12345", "9223372036854775808", "18446744073709551615"] {
                for (member, score) in walk_from(connection, key, cursor.as_bytes(), "COUNT 50") {
                    assert_eq!(expected.get(&member), Some(&score), "cursor {cursor}");
                }
            }
            assert!(walk(connection, key, "") == expected);
        }
    });
}

#[test]
fn zscan_finds_members_that_stay_while_others_come_and_go() {
    on_connection(|connection| {
        for (key, stay, others, count) in [
            ("ends-changing", 1000, 4000, 10),
            ("ends-changing-few", 10, 2000, 1),
        ] {
            let staying = scores("stay", stay);
            let leaving = scores("leave", others);
            let options = format!("COUNT {count}");
            add(connection, key, &staying);
            let mut cursor = b"0".to_vec();
            let mut all = Scores::new();
            for step in 0..MOST_STEPS {
                if step < 80 && step % 10 == 0 {
                    add(connection, key, &leaving);
                }
                if step < 80 && step % 10 == 5 {
                    remove(connection, key, &leaving);
                }
                let (next, found) = zscan(connection, key, &cursor, &options);
                all.extend(found);
                cursor = next;
                if cursor == b"0" {
                    break;
                }
            }
            assert!(cursor == b"0", "the walk does not end");
            all.retain(|member, _| member.starts_with(b"stay:"));
            assert!(all == staying);
        }
    });
}

#[test]
fn zscan_finds_members_that_stay_while_most_are_removed() {
    on_connection(|connection| {
        let staying = scores("stay", 50);
        let leaving = scores("leave", 5000);
        add(connection, "ends-shrinking", &staying);
        add(connection, "ends-shrinking", &leaving);
        let (cursor, mut all) = zscan(connection, "ends-shrinking", b"0", "COUNT 1000");
        remove(connection, "ends-shrinking", &leaving);
        if cursor != b"0" {
            all.extend(walk_from(connection, "ends-shrinking", &cursor, ""));
        }
        let mut all: Scores = all.into_iter().collect();
        all.retain(|member, _| member.starts_with(b"stay:"));
        assert!(all == staying);
        assert!(walk(connection, "ends-shrinking", "") == staying);
    });
}
