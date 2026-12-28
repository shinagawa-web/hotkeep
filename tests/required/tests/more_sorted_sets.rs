use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_seconds_left, on_connection,
    request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_LIMIT: &[u8] = b"-ERR min or max is not a float\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const NO_NUMBERS: [&str; 9] = [
    "",
    "x",
    "1.5",
    "+1",
    "01",
    "-0",
    "(1",
    "9223372036854775808",
    "-9223372036854775809",
];
const NO_LIMITS: [&str; 18] = [
    "", "x", "1x", "1e", "e5", ".", "-", "+", "--1", "1,5", "0x", "in", "nan", "-nan", "(", "((1",
    "[1", "1\n",
];
const SIZES: [usize; 3] = [10, 60, 600];
const SCORES: [&str; 10] = [
    "-inf", "-2.5", "-1", "0", "0.5", "1", "2", "3.5", "1000", "inf",
];
const RANGES: [(&str, usize, usize); 28] = [
    ("-inf +inf", 0, 10),
    ("-inf inf", 0, 10),
    ("-Infinity INF", 0, 10),
    ("-1e309 1e309", 0, 10),
    ("(-inf (+inf", 1, 9),
    ("(-inf inf", 1, 10),
    ("-inf (inf", 0, 9),
    ("-inf -inf", 0, 1),
    ("inf inf", 9, 10),
    ("(inf inf", 0, 0),
    ("-inf (-inf", 0, 0),
    ("inf -inf", 0, 0),
    ("-inf 0", 0, 4),
    ("1 inf", 5, 10),
    ("-2.5 0", 1, 4),
    ("(-2.5 0", 2, 4),
    ("-2.5 (0", 1, 3),
    ("(-2.5 (0", 2, 3),
    ("(-1 2000", 3, 9),
    ("-0 0", 3, 4),
    ("1 1", 5, 6),
    ("(1 1", 0, 0),
    ("1 (1", 0, 0),
    ("1 0", 0, 0),
    ("0.6 0.9", 0, 0),
    ("1001 1e300", 0, 0),
    ("1e0 +3.5", 5, 8),
    ("0x1 0x2", 5, 7),
];

type Member = (String, &'static str);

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

fn with_scores<'a>(members: impl Iterator<Item = &'a Member>) -> Vec<u8> {
    let words: Vec<_> = members
        .flat_map(|(member, score)| [member.as_str(), score])
        .collect();
    array(&words)
}

fn expect_all(connection: &mut Connection, key: &str, left: &[Member], removed: &[Member]) {
    let mut steps = vec![
        (format!("ZCARD {key}"), number(left.len())),
        (
            format!("EXISTS {key}"),
            number(usize::from(!left.is_empty())),
        ),
        (
            format!("ZRANGE {key} 0 -1 WITHSCORES"),
            with_scores(left.iter()),
        ),
        (
            format!("ZREVRANGE {key} 0 -1 WITHSCORES"),
            with_scores(left.iter().rev()),
        ),
    ];
    for (rank, (member, score)) in left.iter().enumerate() {
        steps.push((format!("ZRANK {key} {member}"), number(rank)));
        steps.push((format!("ZSCORE {key} {member}"), bulk(score.as_bytes())));
    }
    for (member, _) in removed {
        steps.push((format!("ZRANK {key} {member}"), MISSING.into()));
        steps.push((format!("ZSCORE {key} {member}"), MISSING.into()));
    }
    let (lines, replies): (Vec<_>, Vec<_>) = steps.into_iter().unzip();
    let requests: Vec<_> = lines.iter().map(|line| words(line)).collect();
    exchange(connection, &requests.concat(), &replies.concat());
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

fn run_with_key(connection: &mut Connection, key: &str, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        run(connection, &line.replace(" KEY", &format!(" {key}")), reply);
    }
}

fn check_counts(key: &str) {
    on_connection(|connection| {
        for (name, arguments) in [
            ("zrevrange", &["", " 0", " x"][..]),
            ("zcount", &["", " 0", " x", " 0 1 2", " x y z"]),
            ("zremrangebyscore", &["", " 0", " x", " 0 1 2", " x y z"]),
        ] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, name, error.as_bytes());
            for arguments in arguments {
                let line = format!("{} {key}{arguments}", name.to_uppercase());
                run(connection, &line, error.as_bytes());
            }
        }
    });
}

fn expect_wrong_type(connection: &mut Connection, key: &str) {
    run_with_key(
        connection,
        key,
        &[
            ("ZREVRANGE KEY 0 -1", WRONG_TYPE),
            ("ZREVRANGE KEY 1 0", WRONG_TYPE),
            ("ZREVRANGE KEY 0 -1 WITHSCORES", WRONG_TYPE),
            ("ZREVRANGE KEY x 1", NOT_A_NUMBER),
            ("ZREVRANGE KEY 0 1 ZZ", SYNTAX),
            ("ZCOUNT KEY 0 1", WRONG_TYPE),
            ("ZCOUNT KEY 1 0", WRONG_TYPE),
            ("ZCOUNT KEY x 1", NOT_A_LIMIT),
            ("ZREMRANGEBYSCORE KEY -inf inf", WRONG_TYPE),
            ("ZREMRANGEBYSCORE KEY 1 0", WRONG_TYPE),
            ("ZREMRANGEBYSCORE KEY 0 x", NOT_A_LIMIT),
        ],
    );
}

#[test]
fn missing_key() {
    check(&[
        ("ZREVRANGE zmore-missing 0 -1", EMPTY),
        ("ZREVRANGE zmore-missing 0 -1 WITHSCORES", EMPTY),
        ("ZCOUNT zmore-missing -inf +inf", b":0\r\n"),
        ("ZREMRANGEBYSCORE zmore-missing -inf +inf", b":0\r\n"),
        ("EXISTS zmore-missing", b":0\r\n"),
    ]);
}

#[test]
fn zrevrange() {
    let everything = format!("{SMALLEST} {LARGEST}");
    let nothing = format!("{LARGEST} {SMALLEST}");
    let from_1 = format!("1 {LARGEST}");
    let to_1 = format!("{SMALLEST} -4");
    check(&[("ZADD zmore-range 1 a 2 b 3 c 4 d 5 e", b":5\r\n")]);
    on_connection(|connection| {
        for (range, members) in [
            ("0 -1", "e d c b a"),
            ("0 0", "e"),
            ("1 3", "d c b"),
            ("4 4", "a"),
            ("-2 -1", "b a"),
            ("-4 2", "d c"),
            ("-5 -5", "e"),
            ("0 -6", ""),
            ("3 1", ""),
            ("-1 -3", ""),
            ("0 5", "e d c b a"),
            ("2 100", "c b a"),
            ("-100 1", "e d"),
            ("5 10", ""),
            ("-100 -50", ""),
            (&everything, "e d c b a"),
            (&nothing, ""),
            (&from_1, "d c b a"),
            (&to_1, "e d"),
        ] {
            let line = format!("ZREVRANGE zmore-range {range}");
            run(connection, &line, &words(members));
        }
    });
}

#[test]
fn zrevrange_of_small_and_large_sets() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("zmore-reversed-{size}");
            let mut members = fill(connection, &key, size);
            members.reverse();
            for (start, stop, from, to) in [
                (0, 2, 0, 3),
                (4, 7, 4, 8),
                (-3, -1, size - 3, size),
                (-6, -5, size - 6, size - 4),
                (-5000, 1, 0, 2),
                (6, 5000, 6, size),
                (5000, 6000, 0, 0),
                (5, 4, 0, 0),
            ] {
                let range = &members[from..to];
                let names: Vec<_> = range.iter().map(|(member, _)| member).collect();
                let line = format!("ZREVRANGE {key} {start} {stop}");
                run(connection, &line, &array(&names));
                let line = format!("{line} WITHSCORES");
                run(connection, &line, &with_scores(range.iter()));
            }
        }
    });
}

#[test]
fn zrevrange_with_equal_scores() {
    check(&[
        (
            "ZADD zmore-equal 1 b 1 a 1 B 1 aa 0 z 2 A 1 10 1 9",
            b":8\r\n",
        ),
        ("ZREVRANGE zmore-equal 0 -1", &words("A b aa a B 9 10 z")),
        (
            "ZREVRANGE zmore-equal 1 3 WITHSCORES",
            &words("b 1 aa 1 a 1"),
        ),
        (
            "ZREVRANGE zmore-equal 0 0 WITHSCORES WITHSCORES",
            &words("A 2"),
        ),
    ]);
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("ZADD zmore-hello -inf a 2.5 b inf c", &b":3\r\n"[..]),
            ("ZREVRANGE zmore-hello 0 -1", &words("c b a")),
            (
                "ZREVRANGE zmore-hello 0 -1 WITHSCORES",
                b"*3\r\n*2\r\n$1\r\nc\r\n,inf\r\n*2\r\n$1\r\nb\r\n,2.5\r\n*2\r\n$1\r\na\r\n,-inf\r\n",
            ),
            (
                "ZREVRANGE zmore-hello 1 1 WITHSCORES",
                b"*1\r\n*2\r\n$1\r\nb\r\n,2.5\r\n",
            ),
            ("ZREVRANGE zmore-hello 3 5 WITHSCORES", EMPTY),
            ("ZREVRANGE zmore-hello-none 0 -1 WITHSCORES", EMPTY),
            ("ZCOUNT zmore-hello (-inf inf", b":2\r\n"),
            ("ZREMRANGEBYSCORE zmore-hello (-inf inf", b":2\r\n"),
            ("ZREVRANGE zmore-hello 0 -1", &words("a")),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn zcount() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("zmore-count-{size}");
            let members = fill(connection, &key, size);
            for (range, from, to) in RANGES {
                let line = format!("ZCOUNT {key} {range}");
                run(connection, &line, &number((to - from) * size / 10));
            }
            expect_all(connection, &key, &members, &[]);
        }
    });
}

#[test]
fn zremrangebyscore() {
    on_connection(|connection| {
        for size in SIZES {
            for (position, (range, from, to)) in RANGES.into_iter().enumerate() {
                let key = format!("zmore-remove-{size}-{position}");
                let mut left = fill(connection, &key, size);
                let removed: Vec<_> = left.drain(from * size / 10..to * size / 10).collect();
                let line = format!("ZREMRANGEBYSCORE {key} {range}");
                run(connection, &line, &number(removed.len()));
                expect_all(connection, &key, &left, &removed);
                run(connection, &line, b":0\r\n");
            }
        }
    });
}

#[test]
fn many_removals_from_one_set() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("zmore-removals-{size}");
            let mut left = fill(connection, &key, size);
            let mut removed = Vec::new();
            for score in ["0.5", "-inf", "inf", "2", "-1", "1000", "1", "-2.5", "0"] {
                let line = format!("ZREMRANGEBYSCORE {key} {score} {score}");
                run(connection, &line, &number(size / 10));
                removed.extend(left.extract_if(.., |member| member.1 == score));
                expect_all(connection, &key, &left, &removed);
            }
            let line = format!("ZREMRANGEBYSCORE {key} 3 4");
            run(connection, &line, &number(size / 10));
            removed.append(&mut left);
            expect_all(connection, &key, &[], &removed);
            let members = fill(connection, &key, size);
            expect_all(connection, &key, &members, &[]);
        }
    });
}

#[test]
fn the_key_goes_with_its_last_member() {
    check(&[
        ("ZADD zmore-last 1 a 2 b", b":2\r\n"),
        ("EXPIRE zmore-last 5000", b":1\r\n"),
        ("ZREMRANGEBYSCORE zmore-last 1 2", b":2\r\n"),
        ("EXISTS zmore-last", b":0\r\n"),
        ("TTL zmore-last", b":-2\r\n"),
        ("ZADD zmore-last 1 a", b":1\r\n"),
        ("TTL zmore-last", b":-1\r\n"),
        ("ZREMRANGEBYSCORE zmore-last 1 1", b":1\r\n"),
        ("SET zmore-last value NX", OK),
    ]);
}

#[test]
fn the_expiry_is_kept() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("zmore-expiry-{size}");
            fill(connection, &key, size);
            run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
            for (line, reply) in [
                (format!("ZREMRANGEBYSCORE {key} 0 1"), size * 3 / 10),
                (format!("ZREMRANGEBYSCORE {key} 0 1"), 0),
                (format!("ZCOUNT {key} -inf inf"), size * 7 / 10),
            ] {
                run(connection, &line, &number(reply));
                expect_seconds_left(connection, &key, 5000);
            }
        }
    });
}

#[test]
fn small_letters() {
    check(&[
        ("ZADD zmore-small 1 a 2 b 3 c", b":3\r\n"),
        ("zrevrange zmore-small 0 1 withscores", &words("c 3 b 2")),
        ("zRevRange zmore-small 0 0 WithScores", &words("c 3")),
        ("zcount zmore-small (1 INF", b":2\r\n"),
        ("zremrangebyscore zmore-small -INF (3", b":2\r\n"),
        ("zrevrange zmore-small 0 -1", &words("c")),
    ]);
}

#[test]
fn wrong_number_of_arguments() {
    check(&[
        ("ZADD zmore-wrong-count 1 a", b":1\r\n"),
        ("SET zmore-wrong-count-string value", OK),
    ]);
    check_counts("zmore-wrong-count");
    check_counts("zmore-wrong-count-string");
    check_counts("zmore-wrong-count-missing");
    check(&[("ZCARD zmore-wrong-count", b":1\r\n")]);
}

#[test]
fn positions_and_options_of_zrevrange() {
    check(&[("ZADD zmore-wrong-range 1 a", b":1\r\n")]);
    on_connection(|connection| {
        for key in ["zmore-wrong-range", "zmore-wrong-range-missing"] {
            for position in NO_NUMBERS {
                run_with_key(
                    connection,
                    key,
                    &[
                        (&format!("ZREVRANGE KEY {position} 1"), NOT_A_NUMBER),
                        (
                            &format!("ZREVRANGE KEY 0 {position} WITHSCORES"),
                            NOT_A_NUMBER,
                        ),
                    ],
                );
            }
            run_with_key(
                connection,
                key,
                &[
                    ("ZREVRANGE KEY 0 1 ZZ", SYNTAX),
                    ("ZREVRANGE KEY 0 1 WITHSCORES ZZ", SYNTAX),
                    ("ZREVRANGE KEY 0 1 ZZ WITHSCORES", SYNTAX),
                    ("ZREVRANGE KEY x y ZZ", SYNTAX),
                ],
            );
        }
    });
}

#[test]
fn limits_that_are_no_numbers() {
    check(&[("ZADD zmore-wrong-limit 1 a", b":1\r\n")]);
    on_connection(|connection| {
        for key in ["zmore-wrong-limit", "zmore-wrong-limit-missing"] {
            for command in ["ZCOUNT", "ZREMRANGEBYSCORE"] {
                for limit in NO_LIMITS {
                    for limits in [
                        format!("{limit} 1"),
                        format!("0 {limit}"),
                        format!("({limit} 1"),
                    ] {
                        if !limits.starts_with("(1 ") {
                            run(
                                connection,
                                &format!("{command} {key} {limits}"),
                                NOT_A_LIMIT,
                            );
                        }
                    }
                }
            }
        }
    });
    check(&[("ZCARD zmore-wrong-limit", b":1\r\n")]);
}

#[test]
fn on_other_types() {
    check(&[
        ("SET zmore-string 5", OK),
        ("HSET zmore-hash a 1", b":1\r\n"),
        ("RPUSH zmore-list a 1", b":2\r\n"),
        ("SADD zmore-set a", b":1\r\n"),
    ]);
    on_connection(|connection| {
        for key in ["zmore-string", "zmore-hash", "zmore-list", "zmore-set"] {
            expect_wrong_type(connection, key);
        }
    });
    check(&[
        ("GET zmore-string", b"$1\r\n5\r\n"),
        ("HGET zmore-hash a", b"$1\r\n1\r\n"),
        ("LRANGE zmore-list 0 -1", &words("a 1")),
        ("SMEMBERS zmore-set", &words("a")),
    ]);
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 11] = [
        ("ZADD zmore-inside 1 a 2 b 3 c 4 d", b":4\r\n"),
        ("ZREVRANGE zmore-inside 0 1 WITHSCORES", &words("d 4 c 3")),
        ("ZCOUNT zmore-inside (1 3", b":2\r\n"),
        ("ZREMRANGEBYSCORE zmore-inside (1 3", b":2\r\n"),
        ("ZREMRANGEBYSCORE zmore-inside x 3", NOT_A_LIMIT),
        ("ZCOUNT zmore-inside 0 x", NOT_A_LIMIT),
        ("ZREVRANGE zmore-inside 0 x", NOT_A_NUMBER),
        ("ZREVRANGE zmore-inside 0 1 ZZ", SYNTAX),
        ("ZCOUNT zmore-inside-string 0 1", WRONG_TYPE),
        ("ZREVRANGE zmore-inside 0 -1", &words("d a")),
        ("ZREMRANGEBYSCORE zmore-inside 4 4", b":1\r\n"),
    ];
    on_connection(|connection| {
        run(connection, "SET zmore-inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*11\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        run(connection, "ZREVRANGE zmore-inside 0 -1", &words("a"));
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "ZREVRANGE KEY 0",
        "ZCOUNT KEY 0",
        "ZCOUNT KEY 0 1 2",
        "ZREMRANGEBYSCORE KEY 0",
        "ZREMRANGEBYSCORE KEY 0 1 2",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("ZADD zmore-aborted 1 a", QUEUED),
            (&wrong.replace("KEY", "zmore-aborted"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS zmore-aborted", b":0\r\n"),
        ]);
    }
}
