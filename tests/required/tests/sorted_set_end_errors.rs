use support::{OK, array, check, on_connection, on_connections, run};

type Step<'a> = (&'a str, &'a [u8]);

const EMPTY: &[u8] = b"*0\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NOTHING_FOUND: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_POSITIVE: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_LIMIT: &[u8] = b"-ERR min or max is not a float\r\n";
const NO_CURSOR: &[u8] = b"-ERR invalid cursor\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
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
const NO_LIMITS: [&str; 10] = ["", "x", "1x", "-", "+", "1,5", "nan", "(", "((1", "[1"];
const COUNTS: [(&str, &[&str]); 7] = [
    ("zpopmin", &[""]),
    ("zpopmax", &[""]),
    ("zrevrank", &["", " KEY", " KEY a b c"]),
    ("zmscore", &["", " KEY"]),
    ("zrevrangebyscore", &["", " KEY", " KEY 1", " KEY x"]),
    (
        "zremrangebyrank",
        &["", " KEY", " KEY 0", " KEY x", " KEY 0 1 2", " KEY x y z"],
    ),
    ("zscan", &["", " KEY"]),
];
const START: &str = "ZADD KEY 1 a 2 b 3 c";

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn check_with_keys(keys: &[&str], steps: &[Step]) {
    on_connection(|connection| {
        for key in keys {
            for (line, reply) in steps {
                run(connection, &line.replace("KEY", key), reply);
            }
        }
    });
}

fn check_watch(name: &str, steps: &[Step], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (number, (line, reply)) in steps.iter().enumerate() {
            println!("{line}");
            for by_other in [true, false] {
                let key = format!("{name}-{number}-{by_other}");
                run(watcher, &START.replace("KEY", &key), b":3\r\n");
                run(watcher, &format!("WATCH {key} {key}-none"), OK);
                let client = if by_other { &mut *other } else { &mut *watcher };
                run(client, &line.replace("KEY", &key), reply);
                run(watcher, "MULTI", OK);
                run(watcher, "PING", QUEUED);
                run(watcher, "EXEC", result);
            }
        }
    });
}

#[test]
fn wrong_number_of_arguments() {
    check(&[
        ("ZADD enderr-count 1 a", b":1\r\n"),
        ("SET enderr-count-string value", OK),
    ]);
    on_connection(|connection| {
        for (name, endings) in COUNTS {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            for ending in endings {
                for key in ["enderr-count", "enderr-count-string", "enderr-count-none"] {
                    let line = format!("{}{ending}", name.to_uppercase()).replace("KEY", key);
                    run(connection, &line, error.as_bytes());
                }
            }
        }
        run(connection, "ZCARD enderr-count", b":1\r\n");
    });
}

#[test]
fn bad_counts_of_pops() {
    check(&[
        ("ZADD enderr-pop 1 a", b":1\r\n"),
        ("SET enderr-pop-string value", OK),
    ]);
    on_connection(|connection| {
        for key in ["enderr-pop", "enderr-pop-string", "enderr-pop-none"] {
            for command in ["ZPOPMIN", "ZPOPMAX"] {
                for count in NO_NUMBERS.iter().chain(&["-1", "-9223372036854775808"]) {
                    let line = format!("{command} {key} {count}");
                    run(connection, &line, NOT_POSITIVE);
                }
                run(connection, &format!("{command} {key} 1 2"), SYNTAX);
                run(connection, &format!("{command} {key} x 2"), SYNTAX);
            }
        }
        run(connection, "ZCARD enderr-pop", b":1\r\n");
    });
}

#[test]
fn bad_positions() {
    check(&[
        ("ZADD enderr-position 1 a", b":1\r\n"),
        ("SET enderr-position-string value", OK),
    ]);
    on_connection(|connection| {
        for key in [
            "enderr-position",
            "enderr-position-string",
            "enderr-position-none",
        ] {
            for position in NO_NUMBERS {
                for range in [format!("{position} 1"), format!("0 {position}")] {
                    let line = format!("ZREMRANGEBYRANK {key} {range}");
                    run(connection, &line, NOT_A_NUMBER);
                }
            }
        }
        run(connection, "ZCARD enderr-position", b":1\r\n");
    });
}

#[test]
fn bad_limits_and_options_of_zrevrangebyscore() {
    let keys = ["enderr-range", "enderr-range-string", "enderr-range-none"];
    check(&[
        ("ZADD enderr-range 1 a", b":1\r\n"),
        ("SET enderr-range-string value", OK),
    ]);
    for limit in NO_LIMITS {
        check_with_keys(
            &keys,
            &[
                (&format!("ZREVRANGEBYSCORE KEY {limit} 1"), NOT_A_LIMIT),
                (
                    &format!("ZREVRANGEBYSCORE KEY 1 {limit} WITHSCORES"),
                    NOT_A_LIMIT,
                ),
            ],
        );
    }
    for number in NO_NUMBERS {
        check_with_keys(
            &keys,
            &[
                (
                    &format!("ZREVRANGEBYSCORE KEY 1 0 LIMIT {number} 1"),
                    NOT_A_NUMBER,
                ),
                (
                    &format!("ZREVRANGEBYSCORE KEY 1 0 LIMIT 0 {number}"),
                    NOT_A_NUMBER,
                ),
            ],
        );
    }
    check_with_keys(
        &keys,
        &[
            ("ZREVRANGEBYSCORE KEY 1 0 ZZ", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 WITHSCORES ZZ", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT 0", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT x", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT 0 1 2", SYNTAX),
            ("ZREVRANGEBYSCORE KEY x y ZZ", SYNTAX),
            ("ZREVRANGEBYSCORE KEY x y LIMIT z 1", NOT_A_NUMBER),
            ("ZREVRANGEBYSCORE KEY x y LIMIT 0 1", NOT_A_LIMIT),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT x 1 ZZ", NOT_A_NUMBER),
            ("ZREVRANGEBYSCORE KEY 1 0 ZZ LIMIT x 1", SYNTAX),
        ],
    );
}

#[test]
fn an_unknown_option_of_zrevrank() {
    check(&[
        ("ZADD enderr-rank 1 a", b":1\r\n"),
        ("SET enderr-rank-string value", OK),
    ]);
    check_with_keys(
        &["enderr-rank", "enderr-rank-string", "enderr-rank-none"],
        &[("ZREVRANK KEY a ZZ", SYNTAX), ("ZREVRANK KEY b ZZ", SYNTAX)],
    );
}

#[test]
fn bad_cursors() {
    check(&[
        ("ZADD enderr-cursor 1 a", b":1\r\n"),
        ("SET enderr-cursor-string value", OK),
    ]);
    for cursor in ["", "x", "-1", "1.5", "1x", "18446744073709551616"] {
        check_with_keys(
            &[
                "enderr-cursor",
                "enderr-cursor-string",
                "enderr-cursor-none",
            ],
            &[
                (&format!("ZSCAN KEY {cursor}"), NO_CURSOR),
                (&format!("ZSCAN KEY {cursor} ZZ"), NO_CURSOR),
            ],
        );
    }
}

#[test]
fn bad_options_of_zscan() {
    let lines = [
        ("ZSCAN KEY 0 COUNT 0", SYNTAX),
        ("ZSCAN KEY 0 COUNT -1", SYNTAX),
        ("ZSCAN KEY 0 COUNT x", NOT_A_NUMBER),
        ("ZSCAN KEY 0 COUNT 9223372036854775808", NOT_A_NUMBER),
        ("ZSCAN KEY 0 COUNT", SYNTAX),
        ("ZSCAN KEY 0 MATCH", SYNTAX),
        ("ZSCAN KEY 0 ZZ", SYNTAX),
        ("ZSCAN KEY 0 ZZ 1", SYNTAX),
        ("ZSCAN KEY 0 COUNT x ZZ", NOT_A_NUMBER),
        ("ZSCAN KEY 0 ZZ COUNT x", SYNTAX),
        ("ZSCAN KEY 0 MATCH a COUNT", SYNTAX),
    ];
    check(&[
        ("ZADD enderr-scan 1 a", b":1\r\n"),
        ("SET enderr-scan-string value", OK),
    ]);
    check_with_keys(&["enderr-scan"], &lines);
    check_with_keys(
        &["enderr-scan-string"],
        &lines.map(|(line, _)| (line, WRONG_TYPE)),
    );
    check_with_keys(
        &["enderr-scan-none"],
        &lines.map(|(line, _)| (line, NOTHING_FOUND)),
    );
}

#[test]
fn on_other_types() {
    check(&[
        ("SET enderr-string 5", OK),
        ("HSET enderr-hash a 1", b":1\r\n"),
        ("RPUSH enderr-list a 1", b":2\r\n"),
        ("SADD enderr-set a", b":1\r\n"),
    ]);
    check_with_keys(
        &["enderr-string", "enderr-hash", "enderr-list", "enderr-set"],
        &[
            ("ZPOPMIN KEY", WRONG_TYPE),
            ("ZPOPMAX KEY", WRONG_TYPE),
            ("ZPOPMIN KEY 0", WRONG_TYPE),
            ("ZPOPMAX KEY 2", WRONG_TYPE),
            ("ZREVRANK KEY a", WRONG_TYPE),
            ("ZMSCORE KEY a b", WRONG_TYPE),
            ("ZREVRANGEBYSCORE KEY 1 0", WRONG_TYPE),
            ("ZREVRANGEBYSCORE KEY 0 1", WRONG_TYPE),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT 0 0", WRONG_TYPE),
            ("ZREVRANGEBYSCORE KEY 1 0 LIMIT -1 2", WRONG_TYPE),
            ("ZREMRANGEBYRANK KEY 0 -1", WRONG_TYPE),
            ("ZREMRANGEBYRANK KEY 1 0", WRONG_TYPE),
            ("ZSCAN KEY 0", WRONG_TYPE),
            ("ZSCAN KEY 7 MATCH a COUNT 5", WRONG_TYPE),
        ],
    );
    check(&[
        ("GET enderr-string", b"$1\r\n5\r\n"),
        ("HGET enderr-hash a", b"$1\r\n1\r\n"),
        ("LRANGE enderr-list 0 -1", &words("a 1")),
        ("SMEMBERS enderr-set", &words("a")),
    ]);
}

#[test]
fn inside_a_transaction() {
    let steps: [Step; 19] = [
        ("ZADD enderr-inside 1 a 2 b 3 c 4 d 5 e 6 f", b":6\r\n"),
        ("ZPOPMIN enderr-inside", &words("a 1")),
        ("ZPOPMAX enderr-inside 2", &words("f 6 e 5")),
        ("ZPOPMIN enderr-inside -1", NOT_POSITIVE),
        ("ZPOPMAX enderr-inside 1 2", SYNTAX),
        ("ZREVRANK enderr-inside b", b":2\r\n"),
        ("ZREVRANK enderr-inside a", b"$-1\r\n"),
        (
            "ZREVRANK enderr-inside b c d",
            b"-ERR wrong number of arguments for 'zrevrank' command\r\n",
        ),
        ("ZMSCORE enderr-inside b a", b"*2\r\n$1\r\n2\r\n$-1\r\n"),
        (
            "ZREVRANGEBYSCORE enderr-inside 4 (2 WITHSCORES LIMIT 1 1",
            &words("c 3"),
        ),
        ("ZREVRANGEBYSCORE enderr-inside x 1", NOT_A_LIMIT),
        ("ZREMRANGEBYRANK enderr-inside 0 x", NOT_A_NUMBER),
        ("ZREMRANGEBYRANK enderr-inside 0 1", b":2\r\n"),
        (
            "ZSCAN enderr-inside 0",
            b"*2\r\n$1\r\n0\r\n*2\r\n$1\r\nd\r\n$1\r\n4\r\n",
        ),
        ("ZSCAN enderr-inside x", NO_CURSOR),
        ("ZPOPMIN enderr-inside-string", WRONG_TYPE),
        ("ZPOPMAX enderr-inside 5", &words("d 4")),
        ("ZPOPMAX enderr-inside", EMPTY),
        ("EXISTS enderr-inside", b":0\r\n"),
    ];
    on_connection(|connection| {
        run(connection, "SET enderr-inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*19\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    on_connection(|connection| {
        for (name, endings) in COUNTS {
            let line = format!("{name}{}", endings.get(1).unwrap_or(&""));
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            for (line, reply) in [
                ("MULTI", OK),
                ("ZADD enderr-aborted 1 a", QUEUED),
                (&line.replace("KEY", "enderr-aborted"), error.as_bytes()),
                ("EXEC", ABORTED),
                ("EXISTS enderr-aborted", b":0\r\n"),
            ] {
                run(connection, line, reply);
            }
        }
    });
}

#[test]
fn watch_sees_changes() {
    check_watch(
        "enderr-changed",
        &[
            ("ZPOPMIN KEY", &words("a 1")),
            ("ZPOPMAX KEY", &words("c 3")),
            ("ZPOPMIN KEY 2", &words("a 1 b 2")),
            ("ZPOPMAX KEY 9", &words("c 3 b 2 a 1")),
            ("ZREMRANGEBYRANK KEY 1 1", b":1\r\n"),
            ("ZREMRANGEBYRANK KEY 0 -1", b":3\r\n"),
        ],
        REFUSED,
    );
}

#[test]
fn watch_sees_nothing_when_nothing_changed() {
    check_watch(
        "enderr-same",
        &[
            ("ZPOPMIN KEY 0", EMPTY),
            ("ZPOPMAX KEY 0", EMPTY),
            ("ZPOPMIN KEY x", NOT_POSITIVE),
            ("ZPOPMAX KEY -1", NOT_POSITIVE),
            ("ZPOPMIN KEY-none", EMPTY),
            ("ZPOPMAX KEY-none 3", EMPTY),
            ("ZREMRANGEBYRANK KEY 5 9", b":0\r\n"),
            ("ZREMRANGEBYRANK KEY 2 1", b":0\r\n"),
            ("ZREMRANGEBYRANK KEY 0 x", NOT_A_NUMBER),
            ("ZREMRANGEBYRANK KEY-none 0 -1", b":0\r\n"),
            ("ZREVRANK KEY a", b":2\r\n"),
            ("ZMSCORE KEY a", &words("1")),
            ("ZREVRANGEBYSCORE KEY 3 2", &words("c b")),
            (
                "ZSCAN KEY 0 MATCH a",
                b"*2\r\n$1\r\n0\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n",
            ),
        ],
        PONG,
    );
}
