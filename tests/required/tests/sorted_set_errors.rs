use support::{Connection, MISSING, OK, array, check, expect_list, hgetall, on_connection, run};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_A_LIMIT: &[u8] = b"-ERR min or max is not a float\r\n";
const NOT_A_SCORE: &[u8] = b"-ERR resulting score is not a number (NaN)\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NX_AND_XX: &[u8] = b"-ERR XX and NX options at the same time are not compatible\r\n";
const GT_LT_NX: &[u8] = b"-ERR GT, LT, and/or NX options at the same time are not compatible\r\n";
const ONE_PAIR: &[u8] = b"-ERR INCR option supports a single increment-element pair\r\n";
const NO_FLOATS: [&str; 23] = [
    "", "x", "1x", "1e", "1e+", "e5", ".", "-", "+", "--1", "1,5", "1_0", "0x", "0xg", "1f", "in",
    "nan", "-nan", "NaN", "+nan", "(1", "1\0", "1\n",
];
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

fn run_with_key(connection: &mut Connection, key: &str, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        run(connection, &line.replace(" KEY", &format!(" {key}")), reply);
    }
}

fn check_with_key(key: &str, steps: &[(&str, &[u8])]) {
    on_connection(|connection| run_with_key(connection, key, steps));
}

fn check_counts(key: &str) {
    on_connection(|connection| {
        for (name, arguments) in [
            ("zadd", &["", " 1", " x", " NX"][..]),
            ("zrem", &[""]),
            ("zscore", &["", " a b"]),
            ("zcard", &[" a"]),
            ("zincrby", &["", " 1", " x", " 1 a b", " x a b"]),
            ("zrank", &["", " a b c"]),
            ("zrange", &["", " 0", " x"]),
            ("zrangebyscore", &["", " 0", " x"]),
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

fn check_sorted_set_commands(key: &str) {
    check_with_key(
        key,
        &[
            ("ZADD KEY 1 a", WRONG_TYPE),
            ("ZADD KEY 1 a 2 b", WRONG_TYPE),
            ("ZADD KEY NX 1 a", WRONG_TYPE),
            ("ZADD KEY XX 1 a", WRONG_TYPE),
            ("ZADD KEY INCR 1 a", WRONG_TYPE),
            ("ZADD KEY x a", NOT_A_FLOAT),
            ("ZADD KEY 1 a x b", NOT_A_FLOAT),
            ("ZADD KEY 1 a 2", SYNTAX),
            ("ZADD KEY NX XX 1 a", NX_AND_XX),
            ("ZADD KEY GT LT 1 a", GT_LT_NX),
            ("ZADD KEY INCR 1 a 2 b", ONE_PAIR),
            ("ZREM KEY a", WRONG_TYPE),
            ("ZREM KEY a b", WRONG_TYPE),
            ("ZSCORE KEY a", WRONG_TYPE),
            ("ZCARD KEY", WRONG_TYPE),
            ("ZINCRBY KEY 1 a", WRONG_TYPE),
            ("ZINCRBY KEY x a", NOT_A_FLOAT),
            ("ZRANK KEY a", WRONG_TYPE),
            ("ZRANK KEY a ZZ", SYNTAX),
            ("ZRANGE KEY 0 -1", WRONG_TYPE),
            ("ZRANGE KEY 1 0", WRONG_TYPE),
            ("ZRANGE KEY 0 -1 REV WITHSCORES", WRONG_TYPE),
            ("ZRANGE KEY x 1", NOT_A_NUMBER),
            ("ZRANGE KEY 0 1 ZZ", SYNTAX),
            ("ZRANGEBYSCORE KEY 0 1", WRONG_TYPE),
            ("ZRANGEBYSCORE KEY 1 0", WRONG_TYPE),
            ("ZRANGEBYSCORE KEY 0 1 LIMIT 0 0", WRONG_TYPE),
            ("ZRANGEBYSCORE KEY x 1", NOT_A_LIMIT),
            ("ZRANGEBYSCORE KEY 0 1 LIMIT x 1", NOT_A_NUMBER),
            ("ZRANGEBYSCORE KEY 0 1 ZZ", SYNTAX),
        ],
    );
}

#[test]
fn wrong_number_of_arguments() {
    check_counts("zwrong-count");
    check(&[("EXISTS zwrong-count", b":0\r\n")]);
}

#[test]
fn wrong_number_of_arguments_on_other_types() {
    check(&[
        ("ZADD zwrong-count-zset 1 a", b":1\r\n"),
        ("SET zwrong-count-string value", OK),
    ]);
    check_counts("zwrong-count-zset");
    check_counts("zwrong-count-string");
    check(&[
        ("ZRANGE zwrong-count-zset 0 -1", &array(&["a"])),
        ("GET zwrong-count-string", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn scores_that_are_no_numbers() {
    check(&[("ZADD zwrong-score 1 a", b":1\r\n")]);
    on_connection(|connection| {
        for score in NO_FLOATS.into_iter().chain(["1e309", "-1e309", "1e-400"]) {
            for key in ["zwrong-score", "zwrong-score-missing"] {
                run_with_key(
                    connection,
                    key,
                    &[
                        (&format!("ZADD KEY {score} a"), NOT_A_FLOAT),
                        (&format!("ZADD KEY INCR {score} a"), NOT_A_FLOAT),
                        (&format!("ZINCRBY KEY {score} a"), NOT_A_FLOAT),
                    ],
                );
            }
        }
    });
    check(&[
        ("ZSCORE zwrong-score a", b"$1\r\n1\r\n"),
        ("EXISTS zwrong-score-missing", b":0\r\n"),
    ]);
}

#[test]
fn one_wrong_score_changes_nothing() {
    check(&[
        ("ZADD zwrong-one 1 a", b":1\r\n"),
        ("ZADD zwrong-one 2 a 3 b x c", NOT_A_FLOAT),
        ("ZADD zwrong-one 2 a nan b 3 c", NOT_A_FLOAT),
        ("ZADD zwrong-one 2 a 3", SYNTAX),
        ("ZRANGE zwrong-one 0 -1 WITHSCORES", &array(&["a", "1"])),
        ("ZADD zwrong-one-missing 2 a x b", NOT_A_FLOAT),
        ("EXISTS zwrong-one-missing", b":0\r\n"),
    ]);
}

#[test]
fn zadd_options() {
    check(&[("ZADD zwrong-options 1 a", b":1\r\n")]);
    for key in ["zwrong-options", "zwrong-options-missing"] {
        check_with_key(
            key,
            &[
                ("ZADD KEY NX XX 5 a", NX_AND_XX),
                ("ZADD KEY XX NX CH 5 a", NX_AND_XX),
                ("ZADD KEY GT LT 5 a", GT_LT_NX),
                ("ZADD KEY NX GT 5 a", GT_LT_NX),
                ("ZADD KEY LT NX 5 a", GT_LT_NX),
                ("ZADD KEY GT LT NX 5 a", GT_LT_NX),
                ("ZADD KEY INCR 5 a 6 b", ONE_PAIR),
                ("ZADD KEY NX 5", SYNTAX),
                ("ZADD KEY NX XX", SYNTAX),
                ("ZADD KEY INCR 5", SYNTAX),
                ("ZADD KEY 5 a NX", SYNTAX),
                ("ZADD KEY 5 a NX b", NOT_A_FLOAT),
                ("ZADD KEY ZZ 5", NOT_A_FLOAT),
                ("ZADD KEY ZZ 5 a", SYNTAX),
                ("ZADD KEY NX ZZ 5", NOT_A_FLOAT),
            ],
        );
    }
    check(&[
        ("ZRANGE zwrong-options 0 -1 WITHSCORES", &array(&["a", "1"])),
        ("EXISTS zwrong-options-missing", b":0\r\n"),
    ]);
}

#[test]
fn which_zadd_error_comes_first() {
    check(&[
        ("ZADD zwrong-first NX XX 1", SYNTAX),
        ("ZADD zwrong-first GT LT 1", SYNTAX),
        ("ZADD zwrong-first NX XX x a", NX_AND_XX),
        ("ZADD zwrong-first GT LT x a", GT_LT_NX),
        ("ZADD zwrong-first NX XX GT 1 a", NX_AND_XX),
        ("ZADD zwrong-first INCR NX XX 1 a 2 b", NX_AND_XX),
        ("ZADD zwrong-first INCR GT LT 1 a 2 b", GT_LT_NX),
        ("ZADD zwrong-first INCR x a 2 b", ONE_PAIR),
        ("EXISTS zwrong-first", b":0\r\n"),
    ]);
}

#[test]
fn increments_that_give_nan() {
    check(&[
        ("ZADD zwrong-nan inf a -inf b", b":2\r\n"),
        ("ZINCRBY zwrong-nan -inf a", NOT_A_SCORE),
        ("ZINCRBY zwrong-nan inf b", NOT_A_SCORE),
        ("ZADD zwrong-nan INCR -inf a", NOT_A_SCORE),
        ("ZADD zwrong-nan XX INCR inf b", NOT_A_SCORE),
        ("ZADD zwrong-nan GT INCR -inf a", NOT_A_SCORE),
        ("ZADD zwrong-nan NX INCR -inf a", MISSING),
        (
            "ZRANGE zwrong-nan 0 -1 WITHSCORES",
            &array(&["b", "-inf", "a", "inf"]),
        ),
    ]);
}

#[test]
fn positions_and_options_of_zrange() {
    check(&[("ZADD zwrong-range 1 a", b":1\r\n")]);
    on_connection(|connection| {
        for key in ["zwrong-range", "zwrong-range-missing"] {
            for position in NO_NUMBERS {
                run_with_key(
                    connection,
                    key,
                    &[
                        (&format!("ZRANGE KEY {position} 1"), NOT_A_NUMBER),
                        (&format!("ZRANGE KEY 0 {position} REV"), NOT_A_NUMBER),
                    ],
                );
            }
            run_with_key(
                connection,
                key,
                &[
                    ("ZRANGE KEY 0 1 ZZ", SYNTAX),
                    ("ZRANGE KEY 0 1 WITHSCORES ZZ", SYNTAX),
                    ("ZRANGE KEY x y ZZ", SYNTAX),
                    ("ZRANK KEY a ZZ", SYNTAX),
                ],
            );
        }
    });
}

#[test]
fn limits_and_options_of_zrangebyscore() {
    check(&[("ZADD zwrong-limit 1 a", b":1\r\n")]);
    on_connection(|connection| {
        for key in ["zwrong-limit", "zwrong-limit-missing"] {
            for limit in NO_FLOATS
                .into_iter()
                .filter(|limit| !["(1", "1\0"].contains(limit))
            {
                run_with_key(
                    connection,
                    key,
                    &[
                        (&format!("ZRANGEBYSCORE KEY {limit} 1"), NOT_A_LIMIT),
                        (&format!("ZRANGEBYSCORE KEY 0 {limit}"), NOT_A_LIMIT),
                        (&format!("ZRANGEBYSCORE KEY ({limit} 1"), NOT_A_LIMIT),
                    ],
                );
            }
            for number in NO_NUMBERS {
                let line = "ZRANGEBYSCORE KEY 0 1 LIMIT";
                run_with_key(
                    connection,
                    key,
                    &[
                        (&format!("{line} {number} 1"), NOT_A_NUMBER),
                        (&format!("{line} 0 {number}"), NOT_A_NUMBER),
                    ],
                );
            }
            run_with_key(
                connection,
                key,
                &[
                    ("ZRANGEBYSCORE KEY ((0 1", NOT_A_LIMIT),
                    ("ZRANGEBYSCORE KEY [0 1", NOT_A_LIMIT),
                    ("ZRANGEBYSCORE KEY 0 1 LIMIT", SYNTAX),
                    ("ZRANGEBYSCORE KEY 0 1 LIMIT 0", SYNTAX),
                    ("ZRANGEBYSCORE KEY 0 1 LIMIT 0 1 LIMIT", SYNTAX),
                    ("ZRANGEBYSCORE KEY 0 1 ZZ", SYNTAX),
                    ("ZRANGEBYSCORE KEY x 1 ZZ", SYNTAX),
                    ("ZRANGEBYSCORE KEY 0 1 ZZ LIMIT x 1", SYNTAX),
                    ("ZRANGEBYSCORE KEY x 1 LIMIT x 1", NOT_A_NUMBER),
                ],
            );
        }
    });
}

#[test]
fn sorted_set_commands_on_a_string() {
    check(&[("SET zwrong-string 5", OK)]);
    check_sorted_set_commands("zwrong-string");
    check(&[("GET zwrong-string", b"$1\r\n5\r\n")]);
}

#[test]
fn sorted_set_commands_on_a_hash() {
    check(&[("HSET zwrong-hash a 1", b":1\r\n")]);
    check_sorted_set_commands("zwrong-hash");
    on_connection(|connection| hgetall(connection, b"zwrong-hash", &[("a", "1")]));
}

#[test]
fn sorted_set_commands_on_a_list() {
    check(&[("RPUSH zwrong-list a 1", b":2\r\n")]);
    check_sorted_set_commands("zwrong-list");
    on_connection(|connection| expect_list(connection, b"zwrong-list", &["a", "1"]));
}

#[test]
fn sorted_set_commands_on_a_set() {
    check(&[("SADD zwrong-set a", b":1\r\n")]);
    check_sorted_set_commands("zwrong-set");
    check(&[("SMEMBERS zwrong-set", &array(&["a"]))]);
}

#[test]
fn other_commands_on_a_sorted_set() {
    check(&[
        ("ZADD zwrong-zset 5 a", b":1\r\n"),
        ("SET zwrong-other value", OK),
    ]);
    check_with_key(
        "zwrong-zset",
        &[
            ("GET KEY", WRONG_TYPE),
            ("INCR KEY", WRONG_TYPE),
            ("DECR KEY", WRONG_TYPE),
            ("INCRBY KEY 2", WRONG_TYPE),
            ("DECRBY KEY 2", WRONG_TYPE),
            ("INCRBY KEY x", NOT_A_NUMBER),
            ("DECRBY KEY x", NOT_A_NUMBER),
            (
                "MGET KEY zwrong-other KEY",
                b"*3\r\n$-1\r\n$5\r\nvalue\r\n$-1\r\n",
            ),
            ("SET KEY value NX", MISSING),
            ("HSET KEY a 1", WRONG_TYPE),
            ("HMSET KEY a 1", WRONG_TYPE),
            ("HSETNX KEY a 1", WRONG_TYPE),
            ("HGET KEY a", WRONG_TYPE),
            ("HMGET KEY a b", WRONG_TYPE),
            ("HGETALL KEY", WRONG_TYPE),
            ("HKEYS KEY", WRONG_TYPE),
            ("HVALS KEY", WRONG_TYPE),
            ("HDEL KEY a", WRONG_TYPE),
            ("HEXISTS KEY a", WRONG_TYPE),
            ("HLEN KEY", WRONG_TYPE),
            ("HINCRBY KEY a 1", WRONG_TYPE),
            ("HINCRBY KEY a x", NOT_A_NUMBER),
            ("LPUSH KEY a", WRONG_TYPE),
            ("RPUSH KEY a", WRONG_TYPE),
            ("LPOP KEY", WRONG_TYPE),
            ("LPOP KEY 0", WRONG_TYPE),
            ("LPOP KEY -1", NOT_A_COUNT),
            ("RPOP KEY", WRONG_TYPE),
            ("RPOP KEY 1", WRONG_TYPE),
            ("RPOP KEY x", NOT_A_COUNT),
            ("LLEN KEY", WRONG_TYPE),
            ("LRANGE KEY 0 -1", WRONG_TYPE),
            ("LRANGE KEY x 1", NOT_A_NUMBER),
            ("LINDEX KEY 0", WRONG_TYPE),
            ("LINDEX KEY x", WRONG_TYPE),
            ("LTRIM KEY 1 0", WRONG_TYPE),
            ("LTRIM KEY x 0", NOT_A_NUMBER),
            ("SADD KEY a", WRONG_TYPE),
            ("SREM KEY a", WRONG_TYPE),
            ("SMEMBERS KEY", WRONG_TYPE),
            ("SISMEMBER KEY a", WRONG_TYPE),
            ("SCARD KEY", WRONG_TYPE),
            ("SPOP KEY", WRONG_TYPE),
            ("SPOP KEY 0", WRONG_TYPE),
            ("SPOP KEY 1", WRONG_TYPE),
            ("SPOP KEY -1", NOT_A_COUNT),
            ("ZRANGE KEY 0 -1 WITHSCORES", &array(&["a", "5"])),
        ],
    );
}

#[test]
fn set_and_setex_replace_a_sorted_set() {
    for (key, command) in [
        ("zwrong-replace", "SET KEY value"),
        ("zwrong-replace-xx", "SET KEY value XX"),
        ("zwrong-replace-setex", "SETEX KEY 5000 value"),
    ] {
        check_with_key(
            key,
            &[
                ("ZADD KEY 1 a 2 b", b":2\r\n"),
                (command, OK),
                ("GET KEY", b"$5\r\nvalue\r\n"),
                ("ZCARD KEY", WRONG_TYPE),
                ("DEL KEY", b":1\r\n"),
                ("ZADD KEY 3 c", b":1\r\n"),
                ("ZRANGE KEY 0 -1", &array(&["c"])),
            ],
        );
    }
}
