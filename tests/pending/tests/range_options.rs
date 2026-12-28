use support::{Connection, MISSING, array, bulk, check, exchange, on_connection, request, run};

type Member = (String, &'static str);

const EMPTY: &[u8] = b"*0\r\n";
const NO_ARRAY: &[u8] = b"*-1\r\n";
const LARGEST: i64 = i64::MAX;
const SMALLEST: i64 = i64::MIN;
const SIZES: [usize; 3] = [10, 60, 600];
const SCORES: [&str; 10] = [
    "-inf", "-2.5", "-1", "0", "0.5", "1", "2", "3.5", "1000", "inf",
];
const RANGES: [(&str, &str, usize, usize); 26] = [
    ("-inf", "+inf", 0, 10),
    ("-Infinity", "INF", 0, 10),
    ("-1e309", "1e309", 0, 10),
    ("(-inf", "(+inf", 1, 9),
    ("(-inf", "inf", 1, 10),
    ("-inf", "(inf", 0, 9),
    ("-inf", "-inf", 0, 1),
    ("inf", "inf", 9, 10),
    ("(inf", "inf", 0, 0),
    ("-inf", "(-inf", 0, 0),
    ("inf", "-inf", 0, 0),
    ("-inf", "0", 0, 4),
    ("1", "inf", 5, 10),
    ("-2.5", "0", 1, 4),
    ("(-2.5", "0", 2, 4),
    ("-2.5", "(0", 1, 3),
    ("(-2.5", "(0", 2, 3),
    ("-0", "0", 3, 4),
    ("1", "1", 5, 6),
    ("(1", "1", 0, 0),
    ("1", "(1", 0, 0),
    ("1", "0", 0, 0),
    ("0.6", "0.9", 0, 0),
    ("1001", "1e300", 0, 0),
    ("1e0", "+3.5", 5, 8),
    ("0x1", "0x2", 5, 7),
];
const LIMITS: [(i64, i64); 17] = [
    (0, 0),
    (0, 1),
    (0, 3),
    (1, 2),
    (3, 0),
    (4, 1),
    (2, -1),
    (0, -7),
    (-1, 5),
    (-1, -1),
    (5, 1000),
    (1000, 1),
    (1000, -1),
    (0, LARGEST),
    (LARGEST, LARGEST),
    (SMALLEST, 1),
    (1, SMALLEST),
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

fn names(members: &[Member]) -> Vec<u8> {
    let names: Vec<_> = members.iter().map(|(member, _)| member).collect();
    array(&names)
}

fn with_scores(members: &[Member]) -> Vec<u8> {
    let words: Vec<_> = members
        .iter()
        .flat_map(|(member, score)| [member.as_str(), score])
        .collect();
    array(&words)
}

fn reversed(members: &[Member]) -> Vec<Member> {
    members.iter().rev().cloned().collect()
}

fn limited(members: &[Member], offset: i64, count: i64) -> &[Member] {
    let Ok(offset) = usize::try_from(offset) else {
        return &[];
    };
    let rest = members.get(offset..).unwrap_or_default();
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    &rest[..count.min(rest.len())]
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

#[test]
fn by_score() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("options-score-{size}");
            let members = fill(connection, &key, size);
            for (least, most, start, end) in RANGES {
                let found = &members[start * size / 10..end * size / 10];
                let line = format!("ZRANGE {key} {least} {most} BYSCORE");
                run(connection, &line, &names(found));
                run(
                    connection,
                    &format!("{line} WITHSCORES"),
                    &with_scores(found),
                );
                let found = reversed(found);
                let line = format!("ZRANGE {key} {most} {least} BYSCORE REV");
                run(connection, &line, &names(&found));
                run(
                    connection,
                    &format!("{line} WITHSCORES"),
                    &with_scores(&found),
                );
            }
        }
    });
}

#[test]
fn by_score_with_limit() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("options-limit-{size}");
            let members = fill(connection, &key, size);
            for (least, most, start, end) in [
                ("-inf", "inf", 0, 10),
                ("(-1", "1000", 3, 9),
                ("1", "0", 0, 0),
            ] {
                let up = &members[start * size / 10..end * size / 10];
                let down = reversed(up);
                for (offset, count) in LIMITS {
                    let options = format!("LIMIT {offset} {count} WITHSCORES");
                    let line = format!("ZRANGE {key} {least} {most} BYSCORE {options}");
                    let found = limited(up, offset, count);
                    run(connection, &line, &with_scores(found));
                    let line = format!("ZRANGE {key} {most} {least} BYSCORE REV {options}");
                    let found = limited(&down, offset, count);
                    run(connection, &line, &with_scores(found));
                }
            }
        }
    });
}

#[test]
fn by_name_with_limit() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("options-name-{size}");
            let members: Vec<Member> = (0..size).map(|n| (format!("m{n:03}"), "0")).collect();
            let mut line = format!("ZADD {key}");
            for (member, score) in members.iter().rev() {
                line += &format!(" {score} {member}");
            }
            run(connection, &line, &number(size));
            for (least, most, start, end) in [
                ("-", "+", 0, size),
                ("[m002", "[m007", 2, 8),
                ("(m002", "(m007", 3, 7),
                ("(m001x", "+", 2, size),
                ("+", "-", 0, 0),
                ("[m007", "[m002", 0, 0),
            ] {
                let up = &members[start..end];
                let down = reversed(up);
                let line = format!("ZRANGE {key} {least} {most} BYLEX");
                let line_down = format!("ZRANGE {key} {most} {least} BYLEX REV");
                run(connection, &line, &names(up));
                run(connection, &line_down, &names(&down));
                for (offset, count) in LIMITS {
                    let limit = format!("LIMIT {offset} {count}");
                    let found = names(limited(up, offset, count));
                    run(connection, &format!("{line} {limit}"), &found);
                    let found = names(limited(&down, offset, count));
                    run(connection, &format!("{line_down} {limit}"), &found);
                }
            }
        }
    });
}

#[test]
fn by_rank_in_reverse() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("options-rank-{size}");
            let members = reversed(&fill(connection, &key, size));
            for (range, start, end) in [
                ("0 -1".to_string(), 0, size),
                ("0 0".to_string(), 0, 1),
                ("1 3".to_string(), 1, 4),
                ("-3 -2".to_string(), size - 3, size - 1),
                (format!("-{} 1", size + 5), 0, 2),
                (format!("5 {LARGEST}"), 5, size),
                (format!("{SMALLEST} {LARGEST}"), 0, size),
                (format!("{size} -1"), 0, 0),
                ("3 1".to_string(), 0, 0),
            ] {
                let found = &members[start..end];
                let line = format!("ZRANGE {key} {range} REV");
                run(connection, &line, &names(found));
                run(
                    connection,
                    &format!("{line} WITHSCORES"),
                    &with_scores(found),
                );
            }
        }
    });
}

#[test]
fn limits_in_the_wrong_order() {
    check(&[
        ("ZADD options-wrong 1 a 2 b 3 c", b":3\r\n"),
        ("ZRANGE options-wrong 3 1 BYSCORE", EMPTY),
        ("ZRANGE options-wrong 1 3 BYSCORE REV", EMPTY),
        ("ZRANGE options-wrong -inf +inf BYSCORE REV", EMPTY),
        ("ZRANGE options-wrong 2 2 BYSCORE REV", &words("b")),
        ("ZRANGE options-wrong 3 1 BYSCORE LIMIT 0 -1", EMPTY),
        ("ZADD options-wrong-names 0 a 0 b", b":2\r\n"),
        ("ZRANGE options-wrong-names + - BYLEX", EMPTY),
        ("ZRANGE options-wrong-names - + BYLEX REV", EMPTY),
        ("ZRANGE options-wrong-names [a [b BYLEX REV", EMPTY),
        ("ZRANGE options-wrong-names [b [b BYLEX REV", &words("b")),
    ]);
}

#[test]
fn options_in_any_order_and_case() {
    on_connection(|connection| {
        run(
            connection,
            "ZADD options-order 1 a 2 b 3 c 4 d 5 e",
            b":5\r\n",
        );
        for options in [
            "BYSCORE REV LIMIT 1 2 WITHSCORES",
            "WITHSCORES LIMIT 1 2 REV BYSCORE",
            "LIMIT 1 2 BYSCORE WITHSCORES REV",
            "REV WITHSCORES BYSCORE LIMIT 1 2",
            "byscore rev limit 1 2 withscores",
            "ByScore Rev Limit 1 2 WithScores",
            "WITHSCORES BYSCORE REV LIMIT 1 2 WITHSCORES",
            "BYSCORE REV LIMIT 0 1 WITHSCORES LIMIT 1 2",
        ] {
            let line = format!("ZRANGE options-order 4 (1 {options}");
            run(connection, &line, &words("c 3 b 2"));
        }
        run(
            connection,
            "ZADD options-order-names 0 a 0 b 0 c 0 d",
            b":4\r\n",
        );
        for options in [
            "BYLEX REV LIMIT 1 2",
            "LIMIT 1 2 REV BYLEX",
            "rev limit 1 2 bylex",
            "LIMIT 0 0 REV ByLex LIMIT 1 2",
        ] {
            let line = format!("ZRANGE options-order-names + - {options}");
            run(connection, &line, &words("c b"));
        }
    });
}

#[test]
fn a_limit_that_leaves_ranks_open() {
    check(&[
        ("ZADD options-open 1 a 2 b 3 c", b":3\r\n"),
        ("ZRANGE options-open 0 -1 LIMIT 0 -1", &words("a b c")),
        ("ZRANGE options-open 0 1 LIMIT 0 -1", &words("a b")),
        (
            "ZRANGE options-open 0 1 REV LIMIT 0 -1 WITHSCORES",
            &words("c 3 b 2"),
        ),
    ]);
}

#[test]
fn missing_key() {
    check(&[
        ("ZRANGE options-missing 0 1 BYSCORE", EMPTY),
        ("ZRANGE options-missing 1 0 BYSCORE REV WITHSCORES", EMPTY),
        ("ZRANGE options-missing - + BYLEX LIMIT 0 5", EMPTY),
        ("ZRANGE options-missing + - BYLEX REV", EMPTY),
        ("ZRANGE options-missing 0 -1 REV", EMPTY),
        ("ZRANK options-missing a WITHSCORE", NO_ARRAY),
        ("ZREVRANK options-missing a WITHSCORE", NO_ARRAY),
        ("EXISTS options-missing", b":0\r\n"),
    ]);
}

#[test]
fn ranks_with_score() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("options-with-{size}");
            let members = fill(connection, &key, size);
            let (mut requests, mut replies) = (Vec::new(), Vec::new());
            for (rank, (member, score)) in members.iter().enumerate() {
                for (command, rank) in [("ZRANK", rank), ("ZREVRANK", size - 1 - rank)] {
                    requests.extend(words(&format!("{command} {key} {member} WITHSCORE")));
                    replies.extend(b"*2\r\n");
                    replies.extend(number(rank));
                    replies.extend(bulk(score.as_bytes()));
                }
            }
            exchange(connection, &requests, &replies);
            for command in ["ZRANK", "ZREVRANK"] {
                let line = format!("{command} {key} m WITHSCORE");
                run(connection, &line, NO_ARRAY);
                run(connection, &format!("{command} {key} m"), MISSING);
            }
            let line = format!("zrank {key} m000 withscore");
            run(connection, &line, b"*2\r\n:0\r\n$4\r\n-inf\r\n");
        }
    });
}

#[test]
fn after_the_set_grows_and_shrinks() {
    on_connection(|connection| {
        let key = "options-changing";
        let mut members = fill(connection, key, 60);
        let expect = |connection: &mut Connection, members: &[Member]| {
            let line = format!("ZRANGE {key} inf -inf BYSCORE REV WITHSCORES");
            run(connection, &line, &with_scores(&reversed(members)));
            let line = format!("ZRANGE {key} -inf (inf BYSCORE LIMIT 7 9");
            run(connection, &line, &names(&members[7..16]));
            let last = format!("ZREVRANK {key} m000 WITHSCORE");
            let reply = [b"*2\r\n", &number(members.len() - 1)[..], &bulk(b"-inf")].concat();
            run(connection, &last, &reply);
        };
        expect(connection, &members);
        for number in 0..80 {
            let member = format!("z{number:03}");
            run(connection, &format!("ZADD {key} inf {member}"), b":1\r\n");
            members.push((member, "inf"));
        }
        expect(connection, &members);
        for (member, _) in members.drain(20..) {
            run(connection, &format!("ZREM {key} {member}"), b":1\r\n");
        }
        expect(connection, &members);
    });
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        let a: &[u8] = b"*2\r\n$1\r\na\r\n,-inf\r\n";
        let b: &[u8] = b"*2\r\n$1\r\nb\r\n,2.5\r\n";
        let c: &[u8] = b"*2\r\n$1\r\nc\r\n,3\r\n";
        let steps: [(&str, &[u8]); 15] = [
            ("ZADD options-hello -inf a 2.5 b 3 c", b":3\r\n"),
            (
                "ZRANGE options-hello -inf 3 BYSCORE WITHSCORES",
                &[b"*3\r\n", a, b, c].concat(),
            ),
            (
                "ZRANGE options-hello 3 -inf BYSCORE REV WITHSCORES LIMIT 1 2",
                &[b"*2\r\n", b, a].concat(),
            ),
            (
                "ZRANGE options-hello 0 0 REV WITHSCORES",
                &[b"*1\r\n", c].concat(),
            ),
            ("ZRANGE options-hello 3 0 BYSCORE WITHSCORES", EMPTY),
            ("ZRANGE options-hello 0 3 BYSCORE", &words("b c")),
            ("ZRANK options-hello a WITHSCORE", b"*2\r\n:0\r\n,-inf\r\n"),
            (
                "ZREVRANK options-hello b WITHSCORE",
                b"*2\r\n:1\r\n,2.5\r\n",
            ),
            ("ZRANK options-hello x WITHSCORE", b"_\r\n"),
            ("ZREVRANK options-hello x WITHSCORE", b"_\r\n"),
            ("ZRANK options-hello-none x WITHSCORE", b"_\r\n"),
            ("ZRANGE options-hello-none 0 1 BYSCORE WITHSCORES", EMPTY),
            ("ZADD options-hello-names 0 a 0 b", b":2\r\n"),
            ("ZRANGE options-hello-names - + BYLEX", &words("a b")),
            ("ZRANGE options-hello-names + - BYLEX REV", &words("b a")),
        ];
        for (line, reply) in steps {
            run(connection, line, reply);
        }
    });
}
