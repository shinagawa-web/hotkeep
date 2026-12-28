use support::{
    Connection, MISSING, OK, array, check, expect_seconds_left, on_connection, on_connections, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const NO_ARRAY: &[u8] = b"*-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_LIMIT: &[u8] = b"-ERR min or max is not a float\r\n";
const NOT_A_NAME: &[u8] = b"-ERR min or max not valid string range item\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const LIMIT_ALONE: &[u8] =
    b"-ERR syntax error, LIMIT is only supported in combination with either BYSCORE or BYLEX\r\n";
const SCORES_BY_NAME: &[u8] =
    b"-ERR syntax error, WITHSCORES not supported in combination with BYLEX\r\n";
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
const NO_SCORES: [&str; 14] = [
    "", "x", "1x", "1e", ".", "-", "+", "--1", "1,5", "nan", "(", "((1", "[1", "1\n",
];
const NO_NAMES: [&str; 10] = ["", "a", "-a", "+a", "--", "++", "-inf", "0", "\0", "]a"];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn set_up(connection: &mut Connection, name: &str) -> [String; 4] {
    let keys = ["zset", "large", "string", "missing"].map(|kind| format!("{name}-{kind}"));
    run(
        connection,
        &format!("ZADD {} 0 a 0 b 0 c", keys[0]),
        b":3\r\n",
    );
    let mut line = format!("ZADD {}", keys[1]);
    for number in 0..200 {
        line += &format!(" 0 m{number}");
    }
    run(connection, &line, b":200\r\n");
    run(connection, &format!("SET {} value", keys[2]), OK);
    keys
}

fn expect_unchanged(connection: &mut Connection, keys: &[String; 4]) {
    let [zset, large, string, missing] = keys;
    let line = format!("ZRANGE {zset} 0 -1 WITHSCORES");
    run(connection, &line, &words("a 0 b 0 c 0"));
    run(connection, &format!("ZCARD {large}"), b":200\r\n");
    run(connection, &format!("GET {string}"), b"$5\r\nvalue\r\n");
    run(connection, &format!("EXISTS {missing}"), b":0\r\n");
}

fn fail_on_every_key(name: &str, errors: &[(&str, &[u8])]) {
    on_connection(|connection| {
        let keys = set_up(connection, name);
        for key in &keys {
            for (line, error) in errors {
                run(connection, &line.replace("KEY", key), error);
            }
        }
        expect_unchanged(connection, &keys);
    });
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        let keys = set_up(connection, "wrong-count");
        for (name, arguments) in [
            ("zrangestore", &["", " KEY", " KEY 0", " KEY x"][..]),
            ("zrangebylex", &["", " -", " x"]),
            ("zrevrangebylex", &["", " +", " x"]),
            ("zlexcount", &["", " -", " x", " - + x", " x y z"]),
            ("zremrangebylex", &["", " -", " x", " - + x", " x y z"]),
            ("zrank", &["", " a WITHSCORE x", " a WITHSCORE WITHSCORE"]),
            (
                "zrevrank",
                &["", " a WITHSCORE x", " a WITHSCORE WITHSCORE"],
            ),
        ] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, name, error.as_bytes());
            for key in &keys {
                for arguments in arguments {
                    let line = format!("{} {key}{arguments}", name.to_uppercase());
                    let line = line.replace("KEY", key);
                    run(connection, &line, error.as_bytes());
                }
            }
        }
        expect_unchanged(connection, &keys);
    });
}

#[test]
fn unknown_unfinished_and_repeated_options() {
    fail_on_every_key(
        "bad-options",
        &[
            ("ZRANGE KEY 0 1 BYSCORE ZZ", SYNTAX),
            ("ZRANGE KEY 0 1 BYINDEX", SYNTAX),
            ("ZRANGE KEY 0 1 WITHSCORE", SYNTAX),
            ("ZRANGE KEY 0 1 BYSCORE ", SYNTAX),
            ("ZRANGE KEY 0 1 BYSCORE LIMIT", SYNTAX),
            ("ZRANGE KEY 0 1 BYSCORE LIMIT 1", SYNTAX),
            ("ZRANGE KEY - + BYLEX LIMIT 1", SYNTAX),
            ("ZRANGE KEY 0 1 LIMIT 1", SYNTAX),
            ("ZRANGE KEY 0 1 REV REV", SYNTAX),
            ("ZRANGE KEY 0 1 BYSCORE BYSCORE", SYNTAX),
            ("ZRANGE KEY - + BYLEX BYLEX", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 ZZ", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 REV REV", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 BYSCORE LIMIT 1", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 WITHSCORES", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 BYSCORE WITHSCORES", SYNTAX),
            ("ZRANGEBYLEX KEY - + ZZ", SYNTAX),
            ("ZRANGEBYLEX KEY - + LIMIT", SYNTAX),
            ("ZRANGEBYLEX KEY - + LIMIT 1", SYNTAX),
            ("ZREVRANGEBYLEX KEY + - ZZ", SYNTAX),
            ("ZREVRANGEBYLEX KEY + - LIMIT 1", SYNTAX),
            ("ZRANK KEY a ZZ", SYNTAX),
            ("ZRANK KEY a WITHSCORES", SYNTAX),
            ("ZRANK KEY a ", SYNTAX),
            ("ZREVRANK KEY a ZZ", SYNTAX),
            ("ZREVRANK KEY a WITHSCORES", SYNTAX),
        ],
    );
}

#[test]
fn options_that_exclude_each_other() {
    fail_on_every_key(
        "excluding",
        &[
            ("ZRANGE KEY 0 1 BYSCORE BYLEX", SYNTAX),
            ("ZRANGE KEY - + BYLEX BYSCORE", SYNTAX),
            ("ZRANGE KEY - + BYLEX REV BYSCORE WITHSCORES", SYNTAX),
            ("ZRANGESTORE KEY KEY 0 1 BYSCORE BYLEX", SYNTAX),
            ("ZRANGE KEY - + BYLEX WITHSCORES", SCORES_BY_NAME),
            ("ZRANGE KEY + - WITHSCORES REV BYLEX", SCORES_BY_NAME),
            ("ZRANGEBYLEX KEY - + WITHSCORES", SCORES_BY_NAME),
            ("ZREVRANGEBYLEX KEY + - WITHSCORES", SCORES_BY_NAME),
            ("ZRANGE KEY 0 1 LIMIT 0 1", LIMIT_ALONE),
            ("ZRANGE KEY 0 1 LIMIT 0 0", LIMIT_ALONE),
            ("ZRANGE KEY 0 1 LIMIT 0 -2", LIMIT_ALONE),
            ("ZRANGE KEY 0 1 REV WITHSCORES LIMIT 1 2", LIMIT_ALONE),
            ("ZRANGESTORE KEY KEY 0 1 LIMIT 0 1", LIMIT_ALONE),
            ("ZREVRANGE KEY 0 1 LIMIT 0 1", LIMIT_ALONE),
        ],
    );
}

#[test]
fn older_commands_do_not_take_the_options_of_zrange() {
    fail_on_every_key(
        "older",
        &[
            ("ZREVRANGE KEY 0 1 REV", SYNTAX),
            ("ZREVRANGE KEY 0 1 BYSCORE", SYNTAX),
            ("ZREVRANGE KEY - + BYLEX", SYNTAX),
            ("ZRANGEBYSCORE KEY 0 1 REV", SYNTAX),
            ("ZRANGEBYSCORE KEY 0 1 BYSCORE", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 REV", SYNTAX),
            ("ZREVRANGEBYSCORE KEY 1 0 BYLEX", SYNTAX),
            ("ZRANGEBYLEX KEY - + REV", SYNTAX),
            ("ZRANGEBYLEX KEY - + BYLEX", SYNTAX),
            ("ZRANGEBYLEX KEY - + BYSCORE", SYNTAX),
            ("ZREVRANGEBYLEX KEY + - REV", SYNTAX),
            ("ZREVRANGEBYLEX KEY + - BYLEX", SYNTAX),
        ],
    );
}

#[test]
fn bad_limits() {
    on_connection(|connection| {
        let keys = set_up(connection, "bad-limits");
        for key in &keys {
            for bad in NO_NUMBERS {
                for line in [
                    format!("ZRANGE {key} {bad} 1 REV"),
                    format!("ZRANGE {key} 0 1 BYSCORE LIMIT {bad} 1"),
                    format!("ZRANGE {key} 0 1 BYSCORE LIMIT 1 {bad}"),
                    format!("ZRANGE {key} - + BYLEX LIMIT {bad} 1"),
                    format!("ZRANGE {key} 0 1 LIMIT 1 {bad}"),
                    format!("ZRANGEBYLEX {key} - + LIMIT {bad} 1"),
                    format!("ZREVRANGEBYLEX {key} + - LIMIT 1 {bad}"),
                    format!("ZRANGESTORE {key} {key} {bad} 1"),
                    format!("ZRANGESTORE {key} {key} 0 {bad} REV"),
                    format!("ZRANGESTORE {key} {key} 0 1 BYSCORE LIMIT {bad} 1"),
                ] {
                    run(connection, &line, NOT_A_NUMBER);
                }
            }
            for bad in NO_SCORES {
                for line in [
                    format!("ZRANGE {key} {bad} 1 BYSCORE"),
                    format!("ZRANGE {key} 0 {bad} BYSCORE REV WITHSCORES"),
                    format!("ZRANGESTORE {key} {key} {bad} 1 BYSCORE"),
                    format!("ZRANGESTORE {key} {key} 0 {bad} BYSCORE REV"),
                ] {
                    run(connection, &line, NOT_A_LIMIT);
                }
            }
            for bad in NO_NAMES {
                for (least, most) in [(bad, "+"), ("-", bad), (bad, bad)] {
                    for line in [
                        format!("ZRANGE {key} {least} {most} BYLEX"),
                        format!("ZRANGE {key} {most} {least} BYLEX REV LIMIT 0 0"),
                        format!("ZRANGEBYLEX {key} {least} {most}"),
                        format!("ZREVRANGEBYLEX {key} {most} {least}"),
                        format!("ZLEXCOUNT {key} {least} {most}"),
                        format!("ZREMRANGEBYLEX {key} {least} {most}"),
                        format!("ZRANGESTORE {key} {key} {least} {most} BYLEX"),
                    ] {
                        run(connection, &line, NOT_A_NAME);
                    }
                }
            }
        }
        expect_unchanged(connection, &keys);
    });
}

#[test]
fn which_error_comes_first() {
    fail_on_every_key(
        "first-error",
        &[
            ("ZRANGE KEY x y BYSCORE ZZ", SYNTAX),
            ("ZRANGE KEY x y BYSCORE LIMIT x 1", NOT_A_NUMBER),
            ("ZRANGE KEY x y BYSCORE LIMIT x 1 ZZ", NOT_A_NUMBER),
            ("ZRANGE KEY x y BYSCORE ZZ LIMIT x 1", SYNTAX),
            ("ZRANGE KEY 0 1 LIMIT BYSCORE 1", NOT_A_NUMBER),
            ("ZRANGE KEY x y BYLEX WITHSCORES", SCORES_BY_NAME),
            ("ZRANGE KEY x y BYLEX WITHSCORES ZZ", SYNTAX),
            ("ZRANGE KEY x y LIMIT 0 1", LIMIT_ALONE),
            ("ZRANGE KEY x y LIMIT 0 1 ZZ", SYNTAX),
            ("ZRANGE KEY x y LIMIT 0 -1", NOT_A_NUMBER),
            ("ZRANGEBYLEX KEY x y ZZ", SYNTAX),
            ("ZRANGEBYLEX KEY x y WITHSCORES", SCORES_BY_NAME),
            ("ZRANGEBYLEX KEY x y LIMIT x 1", NOT_A_NUMBER),
            ("ZRANGESTORE KEY KEY x y WITHSCORES", SYNTAX),
            ("ZRANGESTORE KEY KEY x y BYLEX WITHSCORES", SYNTAX),
            ("ZRANGESTORE KEY KEY x y LIMIT 0 1", LIMIT_ALONE),
            ("ZRANGESTORE KEY KEY x y BYLEX LIMIT x 1", NOT_A_NUMBER),
        ],
    );
}

#[test]
fn wrong_types() {
    let keys = ["string", "hash", "list", "set"].map(|kind| format!("wrong-type-{kind}"));
    on_connection(|connection| {
        let [string, hash, list, set] = &keys;
        run(connection, &format!("SET {string} 5"), OK);
        run(connection, &format!("HSET {hash} a 1"), b":1\r\n");
        run(connection, &format!("RPUSH {list} a"), b":1\r\n");
        run(connection, &format!("SADD {set} a"), b":1\r\n");
        run(connection, "ZADD wrong-type-to 1 a", b":1\r\n");
        run(connection, "EXPIRE wrong-type-to 5000", b":1\r\n");
        for key in &keys {
            for line in [
                "ZRANGE KEY 0 1 BYSCORE",
                "ZRANGE KEY 1 0 BYSCORE",
                "ZRANGE KEY 0 1 BYSCORE LIMIT 0 0",
                "ZRANGE KEY 0 1 BYSCORE LIMIT -1 1",
                "ZRANGE KEY - + BYLEX",
                "ZRANGE KEY + - BYLEX REV",
                "ZRANGE KEY 0 1 REV",
                "ZRANGE KEY 0 1 LIMIT 0 -1",
                "ZRANGEBYLEX KEY - +",
                "ZRANGEBYLEX KEY + -",
                "ZREVRANGEBYLEX KEY + -",
                "ZLEXCOUNT KEY - +",
                "ZLEXCOUNT KEY + -",
                "ZREMRANGEBYLEX KEY - +",
                "ZREMRANGEBYLEX KEY + -",
                "ZRANK KEY a WITHSCORE",
                "ZREVRANK KEY a WITHSCORE",
                "ZRANGESTORE KEY KEY 0 1",
                "ZRANGESTORE wrong-type-to KEY 0 1",
                "ZRANGESTORE wrong-type-to KEY 5 1",
                "ZRANGESTORE wrong-type-to KEY 0 1 BYSCORE",
                "ZRANGESTORE wrong-type-to KEY - + BYLEX",
                "ZRANGESTORE wrong-type-none KEY 0 1",
            ] {
                run(connection, &line.replace("KEY", key), WRONG_TYPE);
            }
        }
        run(connection, &format!("GET {string}"), b"$1\r\n5\r\n");
        run(connection, &format!("HGET {hash} a"), b"$1\r\n1\r\n");
        run(connection, &format!("LRANGE {list} 0 -1"), &words("a"));
        run(connection, &format!("SMEMBERS {set}"), &words("a"));
        run(connection, "ZRANGE wrong-type-to 0 -1", &words("a"));
        expect_seconds_left(connection, "wrong-type-to", 5000);
        run(connection, "EXISTS wrong-type-none", b":0\r\n");
    });
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 18] = [
        ("ZADD inside 0 a 0 b 0 c 0 d", b":4\r\n"),
        ("ZRANGE inside 0 0 BYSCORE LIMIT 1 2", &words("b c")),
        ("ZRANGE inside + (b BYLEX REV", &words("d c")),
        ("ZRANGE inside x 1 BYSCORE", NOT_A_LIMIT),
        ("ZRANGE inside 0 1 LIMIT 0 1", LIMIT_ALONE),
        ("ZRANGEBYLEX inside [b (d", &words("b c")),
        ("ZREVRANGEBYLEX inside b -", NOT_A_NAME),
        ("ZLEXCOUNT inside - +", b":4\r\n"),
        ("ZRANGESTORE inside-to inside 1 2", b":2\r\n"),
        ("ZRANGE inside-to 0 -1", &words("b c")),
        ("ZREMRANGEBYLEX inside [a [b", b":2\r\n"),
        ("ZRANGESTORE inside-to inside x 2", NOT_A_NUMBER),
        ("ZRANGESTORE inside-string inside-string 0 1", WRONG_TYPE),
        ("ZRANK inside d WITHSCORE", b"*2\r\n:1\r\n$1\r\n0\r\n"),
        ("ZRANK inside a WITHSCORE", NO_ARRAY),
        ("ZRANGESTORE inside inside 5 6", b":0\r\n"),
        ("ZRANGE inside - + BYLEX", EMPTY),
        ("ZRANK inside d", MISSING),
    ];
    on_connection(|connection| {
        run(connection, "SET inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*18\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
        run(connection, "ZRANGE inside-to 0 -1", &words("b c"));
        run(connection, "EXISTS inside", b":0\r\n");
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for wrong in [
        "ZRANGESTORE KEY KEY 0",
        "ZRANGEBYLEX KEY -",
        "ZREVRANGEBYLEX KEY +",
        "ZLEXCOUNT KEY - + x",
        "ZREMRANGEBYLEX KEY -",
        "ZRANK KEY",
    ] {
        let name = wrong.split(' ').next().unwrap().to_lowercase();
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("ZADD aborted 1 a", QUEUED),
            (&wrong.replace("KEY", "aborted"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn too_many_arguments_for_a_rank_inside_a_transaction() {
    for name in ["zrank", "zrevrank"] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        let key = format!("too-many-{name}");
        check(&[
            ("MULTI", OK),
            (&format!("ZADD {key} 1 a"), QUEUED),
            (&format!("{name} {key} a WITHSCORE x"), QUEUED),
            ("EXEC", format!("*2\r\n:1\r\n{error}").as_bytes()),
            (&format!("EXISTS {key}"), b":1\r\n"),
        ]);
    }
}

#[test]
fn what_watch_sees() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            panic!("expected two connections");
        };
        for (line, reply, is_seen) in [
            ("ZRANGESTORE watched source 0 1", &b":2\r\n"[..], true),
            ("ZRANGESTORE watched watched 0 -1", b":3\r\n", true),
            ("ZRANGESTORE watched source 5 6", b":0\r\n", true),
            ("ZRANGESTORE watched none 0 1", b":0\r\n", true),
            ("ZREMRANGEBYLEX watched [a [a", b":1\r\n", true),
            ("ZREMRANGEBYLEX watched - +", b":3\r\n", true),
            ("ZREMRANGEBYLEX watched [x [z", b":0\r\n", false),
            ("ZREMRANGEBYLEX watched x z", NOT_A_NAME, false),
            ("ZRANGESTORE target watched 0 1", b":2\r\n", false),
            ("ZRANGESTORE watched source x 1", NOT_A_NUMBER, false),
            ("ZRANGESTORE watched string 0 1", WRONG_TYPE, false),
            ("ZRANGESTORE watched source 0 1 ZZ", SYNTAX, false),
            ("ZRANGE watched 0 0 BYSCORE", &words("a b c"), false),
            ("ZRANGEBYLEX watched - +", &words("a b c"), false),
            ("ZREVRANGEBYLEX watched + -", &words("c b a"), false),
            ("ZLEXCOUNT watched - +", b":3\r\n", false),
            (
                "ZRANK watched b WITHSCORE",
                b"*2\r\n:1\r\n$1\r\n0\r\n",
                false,
            ),
        ] {
            let name = |line: &str| {
                line.split(' ')
                    .map(|word| match word {
                        "watched" | "source" | "none" | "string" | "target" => {
                            format!("watch-{word}")
                        }
                        _ => word.into(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            other.send(&words("DEL watch-watched watch-source"));
            other.receive_exactly(4);
            run(other, "SET watch-string value", OK);
            run(other, "ZADD watch-watched 0 a 0 b 0 c", b":3\r\n");
            run(other, "ZADD watch-source 1 x 2 y", b":2\r\n");
            run(watcher, "WATCH watch-watched", OK);
            run(other, &name(line), reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            let result: &[u8] = if is_seen {
                b"*-1\r\n"
            } else {
                b"*1\r\n+PONG\r\n"
            };
            run(watcher, "EXEC", result);
        }
    });
}

#[test]
fn what_watch_sees_of_a_missing_key() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            panic!("expected two connections");
        };
        run(other, "ZADD watch-new-source 1 a 2 b", b":2\r\n");
        for (line, reply, result) in [
            (
                "ZRANGESTORE watch-new watch-new-none 0 1",
                &b":0\r\n"[..],
                &b"*1\r\n+PONG\r\n"[..],
            ),
            (
                "ZREMRANGEBYLEX watch-new - +",
                b":0\r\n",
                b"*1\r\n+PONG\r\n",
            ),
            (
                "ZRANGESTORE watch-new watch-new-source 0 1",
                b":2\r\n",
                b"*-1\r\n",
            ),
        ] {
            run(watcher, "WATCH watch-new", OK);
            run(other, line, reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", result);
        }
    });
}
