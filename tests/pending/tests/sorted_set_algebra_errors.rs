use support::{
    Connection, OK, array, bulk, check, exchange, on_connection, on_connections, request, run,
};

type Step<'a> = (&'a str, &'a [u8]);

const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const OUT_OF_RANGE: &[u8] = b"-ERR value is out of range\r\n";
const TOO_SMALL: &[u8] = b"-ERR value is out of range, value must between -9223372036854775807 and 9223372036854775807\r\n";
const NOT_A_WEIGHT: &[u8] = b"-ERR weight value is not a float\r\n";
const NOT_A_LIMIT: &[u8] = b"-ERR LIMIT can't be negative\r\n";
const NO_KEYS_TO_POP: &[u8] = b"-ERR numkeys should be greater than 0\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR count should be greater than 0\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const LARGEST: &str = "9223372036854775807";
const NO_NUMBERS: [&str; 9] = [
    "",
    "x",
    "1.5",
    "+1",
    "01",
    "-0",
    " 1",
    "9223372036854775808",
    "-9223372036854775809",
];
const NOT_POSITIVE: [&str; 3] = ["0", "-1", "-9223372036854775808"];
const COMBINING: [&str; 7] = [
    "ZUNION",
    "ZINTER",
    "ZDIFF",
    "ZINTERCARD",
    "ZUNIONSTORE algerr-to",
    "ZINTERSTORE algerr-to",
    "ZDIFFSTORE algerr-to",
];
const WEIGHING: [&str; 4] = [
    "ZUNION",
    "ZINTER",
    "ZUNIONSTORE algerr-to",
    "ZINTERSTORE algerr-to",
];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn arguments_error(name: &str) -> Vec<u8> {
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn no_keys_error(command: &str) -> Vec<u8> {
    let name = command.split(' ').next().unwrap().to_lowercase();
    format!("-ERR at least 1 input key is needed for '{name}' command\r\n").into_bytes()
}

fn run_parts(connection: &mut Connection, parts: &[&str], reply: &[u8]) {
    let words: Vec<_> = parts.iter().map(|part| part.as_bytes()).collect();
    exchange(connection, &request(&words), reply);
}

fn check_watch(prefix: &str, watched: &str, steps: &[Step], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (number, (line, reply)) in steps.iter().enumerate() {
            println!("watching {watched} during {line}");
            for by_other in [true, false] {
                let name = format!("{prefix}-{number}-{by_other}-");
                run(watcher, &format!("ZADD {name}a 1 a 2 b"), b":2\r\n");
                run(watcher, &format!("ZADD {name}to 1 x"), b":1\r\n");
                run(watcher, &format!("SET {name}string value"), OK);
                run(watcher, &format!("WATCH {name}{watched}"), OK);
                let client = if by_other { &mut *other } else { &mut *watcher };
                run(client, &line.replace('@', &name), reply);
                run(watcher, "MULTI", OK);
                run(watcher, "PING", QUEUED);
                run(watcher, "EXEC", result);
            }
        }
    });
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        for (name, endings) in [
            ("zunion", &["", " 1", " x"][..]),
            ("zinter", &["", " 1", " 0"]),
            ("zdiff", &["", " 1", " x"]),
            ("zintercard", &["", " 1", " x"]),
            ("zunionstore", &["", " to", " to 1", " to x"]),
            ("zinterstore", &["", " to", " to 1", " to 0"]),
            ("zdiffstore", &["", " to", " to 1", " to x"]),
            ("zmpop", &["", " 1", " 1 algerr-none", " 0 MIN"]),
            ("zrandmember", &[""]),
        ] {
            for ending in endings {
                let line = format!("{}{ending}", name.to_uppercase());
                run(connection, &line, &arguments_error(name));
            }
        }
    });
}

#[test]
fn bad_numbers_of_keys() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-keys 1 a", b":1\r\n");
        run(connection, "SET algerr-keys-string value", OK);
        for key in ["algerr-keys", "algerr-keys-string", "algerr-keys-none"] {
            for command in COMBINING {
                let parts: Vec<_> = command.split(' ').collect();
                for keys in NO_NUMBERS {
                    let line = [&parts[..], &[keys, key]].concat();
                    run_parts(connection, &line, NOT_A_NUMBER);
                    let line = [&parts[..], &[keys, key, "WRONG"]].concat();
                    run_parts(connection, &line, NOT_A_NUMBER);
                }
                let error = no_keys_error(command);
                for keys in NOT_POSITIVE {
                    run(connection, &format!("{command} {keys} {key}"), &error);
                    let line = format!("{command} {keys} {key} WRONG");
                    run(connection, &line, &error);
                }
                for keys in ["2", "3", "1000000", LARGEST] {
                    run(connection, &format!("{command} {keys} {key}"), SYNTAX);
                }
                let line = format!("{command} 3 {key} WEIGHTS");
                run(connection, &line, SYNTAX);
            }
            for keys in NO_NUMBERS.iter().chain(&NOT_POSITIVE) {
                run_parts(connection, &["ZMPOP", keys, key, "MIN"], NO_KEYS_TO_POP);
                let line = ["ZMPOP", keys, key, "WRONG", "COUNT", "0"];
                run_parts(connection, &line, NO_KEYS_TO_POP);
            }
            for keys in ["2", "3", LARGEST] {
                run(connection, &format!("ZMPOP {keys} {key} MIN"), SYNTAX);
            }
        }
        run(connection, "EXISTS algerr-to", b":0\r\n");
        run(connection, "ZCARD algerr-keys", b":1\r\n");
    });
}

#[test]
fn bad_weights() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-weights 1 a", b":1\r\n");
        for command in WEIGHING {
            for key in ["algerr-weights", "algerr-weights-none"] {
                for weight in ["x", "1x", "nan", "1,5", "-", "--1"] {
                    let line = format!("{command} 1 {key} WEIGHTS {weight}");
                    run(connection, &line, NOT_A_WEIGHT);
                    run(connection, &format!("{line} WRONG"), NOT_A_WEIGHT);
                    let line = format!("{command} 2 {key} {key} WEIGHTS 1 {weight}");
                    run(connection, &line, NOT_A_WEIGHT);
                }
                for ending in [
                    "1 KEY WEIGHTS",
                    "2 KEY KEY WEIGHTS 1",
                    "2 KEY KEY WEIGHTS x",
                    "1 KEY WEIGHTS 1 2",
                    "1 KEY WEIGHTS 1 x",
                    "1 KEY WRONG WEIGHTS x",
                    "1 KEY WEIGHTS 1 WEIGHTS",
                ] {
                    let line = format!("{command} {}", ending.replace("KEY", key));
                    run(connection, &line, SYNTAX);
                }
            }
        }
        run(connection, "EXISTS algerr-to", b":0\r\n");
    });
}

#[test]
fn bad_options() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-options 1 a", b":1\r\n");
        for key in ["algerr-options", "algerr-options-none"] {
            for command in COMBINING {
                for ending in ["WRONG", "algerr-options", "WITHSCORE", "WEIGHT 1", "1"] {
                    run(connection, &format!("{command} 1 {key} {ending}"), SYNTAX);
                }
            }
            for command in WEIGHING {
                for ending in [
                    "AGGREGATE",
                    "AGGREGATE AVERAGE",
                    "AGGREGATE MIN WRONG",
                    "AGGREGATE WEIGHTS 1",
                    "LIMIT 1",
                ] {
                    run(connection, &format!("{command} 1 {key} {ending}"), SYNTAX);
                }
            }
            for command in ["ZDIFF", "ZDIFFSTORE algerr-to", "ZINTERCARD"] {
                for ending in ["WEIGHTS 1", "AGGREGATE SUM", "LIMIT"] {
                    run(connection, &format!("{command} 1 {key} {ending}"), SYNTAX);
                }
            }
            for command in &COMBINING[3..] {
                let line = format!("{command} 1 {key} WITHSCORES");
                run(connection, &line, SYNTAX);
            }
        }
        run(connection, "EXISTS algerr-to", b":0\r\n");
    });
}

#[test]
fn bad_limits() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-limit 1 a", b":1\r\n");
        for key in ["algerr-limit", "algerr-limit-none"] {
            for limit in NO_NUMBERS.iter().chain(&NOT_POSITIVE[1..]) {
                let line = ["ZINTERCARD", "1", key, "LIMIT", limit];
                run_parts(connection, &line, NOT_A_LIMIT);
                let line = ["ZINTERCARD", "1", key, "LIMIT", limit, "WRONG"];
                run_parts(connection, &line, NOT_A_LIMIT);
            }
            for ending in [
                "LIMIT 1 WRONG",
                "WRONG LIMIT x",
                "LIMIT 1 LIMIT",
                "LIMIT 1 2",
            ] {
                run(connection, &format!("ZINTERCARD 1 {key} {ending}"), SYNTAX);
            }
        }
        let line = format!("ZINTERCARD 1 algerr-limit LIMIT {LARGEST}");
        run(connection, &line, b":1\r\n");
    });
}

#[test]
fn bad_pops() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-pop 1 a", b":1\r\n");
        run(connection, "SET algerr-pop-string value", OK);
        for key in ["algerr-pop", "algerr-pop-string", "algerr-pop-none"] {
            for count in NO_NUMBERS.iter().chain(&NOT_POSITIVE) {
                let line = ["ZMPOP", "1", key, "MIN", "COUNT", count];
                run_parts(connection, &line, NOT_A_COUNT);
                let line = ["ZMPOP", "1", key, "MAX", "COUNT", count, "WRONG"];
                run_parts(connection, &line, NOT_A_COUNT);
            }
            for ending in [
                "LEFT",
                "COUNT 1 MIN",
                "WRONG COUNT 0",
                "MIN COUNT",
                "MIN MAX",
                "MIN 1",
                "MIN WITHSCORES",
                "MIN COUNT 1 COUNT 1",
                "MIN COUNT 1 WRONG",
            ] {
                run(connection, &format!("ZMPOP 1 {key} {ending}"), SYNTAX);
            }
        }
        run(connection, "ZCARD algerr-pop", b":1\r\n");
        let line = format!("ZMPOP 1 algerr-pop-none MIN COUNT {LARGEST}");
        run(connection, &line, REFUSED);
    });
}

#[test]
fn bad_random_counts() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-random 1 a", b":1\r\n");
        run(connection, "SET algerr-random-string value", OK);
        for key in [
            "algerr-random",
            "algerr-random-string",
            "algerr-random-none",
        ] {
            for count in NO_NUMBERS.iter().chain(&["WITHSCORES"]) {
                run_parts(connection, &["ZRANDMEMBER", key, count], NOT_A_NUMBER);
                let line = ["ZRANDMEMBER", key, count, "WRONG"];
                run_parts(connection, &line, NOT_A_NUMBER);
            }
            for (ending, reply) in [
                ("1 WRONG", SYNTAX),
                ("1 WITHSCORES WITHSCORES", SYNTAX),
                ("0 1", SYNTAX),
                ("-9223372036854775808", TOO_SMALL),
                ("-9223372036854775808 WITHSCORES", TOO_SMALL),
                ("9223372036854775807 WITHSCORES", OUT_OF_RANGE),
                ("4611686018427387904 WITHSCORES", OUT_OF_RANGE),
            ] {
                run(connection, &format!("ZRANDMEMBER {key} {ending}"), reply);
            }
        }
        let line = format!("ZRANDMEMBER algerr-random {LARGEST}");
        run(connection, &line, &words("a"));
    });
}

#[test]
fn wrong_types() {
    on_connection(|connection| {
        run(connection, "ZADD algerr-type-a 1 a", b":1\r\n");
        run(connection, "ZADD algerr-type-to 5 x", b":1\r\n");
        for (make, reply) in [
            ("SET algerr-type value", OK),
            ("RPUSH algerr-type a", b":1\r\n"),
            ("HSET algerr-type f v", b":1\r\n"),
        ] {
            run(connection, make, reply);
            for command in COMBINING {
                let command = command.replace("algerr-to", "algerr-type-to");
                for ending in [
                    "1 KEY",
                    "2 KEY KEY",
                    "2 KEY algerr-type-a",
                    "2 algerr-type-a KEY",
                    "2 algerr-type-none KEY",
                    "3 algerr-type-a algerr-type-none KEY",
                    "1 KEY WRONG",
                    "1 KEY WEIGHTS",
                    "1 KEY WEIGHTS x",
                    "1 KEY AGGREGATE WRONG",
                    "1 KEY LIMIT x",
                ] {
                    let line = format!("{command} {ending}").replace("KEY", "algerr-type");
                    run(connection, &line, WRONG_TYPE);
                }
            }
            run(connection, "DEL algerr-type", b":1\r\n");
        }
        run(
            connection,
            "ZRANGE algerr-type-to 0 -1 WITHSCORES",
            &words("x 5"),
        );
        run(connection, "EXISTS algerr-type-none", b":0\r\n");
    });
}

#[test]
fn inside_multi_and_exec() {
    let steps: [Step; 13] = [
        ("ZADD algerr-multi-a 1 a 2 b", b":2\r\n"),
        ("SET algerr-multi-string value", b"+OK\r\n"),
        (
            "ZUNION 1 algerr-multi-a WITHSCORES",
            b"*4\r\n$1\r\na\r\n$1\r\n1\r\n$1\r\nb\r\n$1\r\n2\r\n",
        ),
        ("ZINTER 1 algerr-multi-string", WRONG_TYPE),
        ("ZDIFF 1 algerr-multi-a WEIGHTS 1", SYNTAX),
        (
            "ZUNIONSTORE algerr-multi-to 1 algerr-multi-a WEIGHTS 3",
            b":2\r\n",
        ),
        (
            "ZINTERSTORE algerr-multi-to 1 algerr-multi-string",
            WRONG_TYPE,
        ),
        ("ZINTERCARD 2 algerr-multi-to algerr-multi-a", b":2\r\n"),
        (
            "ZMPOP 1 algerr-multi-to MAX",
            b"*2\r\n$15\r\nalgerr-multi-to\r\n*1\r\n*2\r\n$1\r\nb\r\n$1\r\n6\r\n",
        ),
        ("ZRANDMEMBER algerr-multi-to", b"$1\r\na\r\n"),
        (
            "ZRANDMEMBER algerr-multi-to -1 WITHSCORES",
            b"*2\r\n$1\r\na\r\n$1\r\n3\r\n",
        ),
        ("ZDIFFSTORE algerr-multi-to 1 algerr-multi-none", b":0\r\n"),
        ("ZMPOP 1 algerr-multi-to MIN", REFUSED),
    ];
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
        for (_, reply) in steps {
            replies.extend(reply);
        }
        run(connection, "EXEC", &replies);
    });
}

#[test]
fn wrong_counts_abort_a_transaction() {
    on_connection(|connection| {
        for (line, name) in [
            ("ZUNION 1", "zunion"),
            ("ZINTER 1", "zinter"),
            ("ZDIFF", "zdiff"),
            ("ZUNIONSTORE algerr-abort 1", "zunionstore"),
            ("ZINTERSTORE algerr-abort 1", "zinterstore"),
            ("ZDIFFSTORE algerr-abort", "zdiffstore"),
            ("ZINTERCARD 1", "zintercard"),
            ("ZMPOP 1 algerr-abort", "zmpop"),
            ("ZRANDMEMBER", "zrandmember"),
        ] {
            run(connection, "MULTI", OK);
            run(connection, "SET algerr-abort value", QUEUED);
            run(connection, line, &arguments_error(name));
            run(connection, "EXEC", ABORTED);
        }
        run(connection, "EXISTS algerr-abort", b":0\r\n");
    });
}

#[test]
fn watch_sees_changes() {
    check_watch(
        "algerr-seen",
        "to",
        &[
            ("ZUNIONSTORE @to 1 @a", b":2\r\n"),
            ("ZINTERSTORE @to 2 @a @a", b":2\r\n"),
            ("ZDIFFSTORE @to 1 @a", b":2\r\n"),
            ("ZUNIONSTORE @to 1 @to", b":1\r\n"),
            ("ZUNIONSTORE @to 1 @none", b":0\r\n"),
            ("ZINTERSTORE @to 2 @a @none", b":0\r\n"),
            ("ZDIFFSTORE @to 2 @a @a", b":0\r\n"),
        ],
        REFUSED,
    );
    check_watch(
        "algerr-made",
        "none",
        &[
            ("ZUNIONSTORE @none 1 @a", b":2\r\n"),
            ("ZINTERSTORE @none 1 @a", b":2\r\n"),
            ("ZDIFFSTORE @none 1 @a", b":2\r\n"),
        ],
        REFUSED,
    );
}

#[test]
fn watch_sees_pops() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (watched, result) in [("a", REFUSED), ("b", PONG), ("none", PONG)] {
            let name = format!("wpop-{watched}");
            run(watcher, &format!("ZADD {name}-a 1 a 2 b"), b":2\r\n");
            run(watcher, &format!("ZADD {name}-b 1 a"), b":1\r\n");
            run(watcher, &format!("WATCH {name}-{watched}"), OK);
            let mut reply = b"*2\r\n".to_vec();
            reply.extend(bulk(format!("{name}-a").as_bytes()));
            reply.extend(b"*1\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n");
            let line = format!("ZMPOP 3 {name}-none {name}-a {name}-b MIN");
            run(other, &line, &reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", result);
        }
    });
}

#[test]
fn watch_does_not_see_reads_and_refused_commands() {
    let steps: [Step; 9] = [
        ("ZUNIONSTORE @other 1 @a", b":2\r\n"),
        ("ZDIFFSTORE @other 1 @a WRONG", SYNTAX),
        ("ZUNIONSTORE @a 1 @string", WRONG_TYPE),
        ("ZINTERSTORE @a 1 @a WEIGHTS x", NOT_A_WEIGHT),
        ("ZUNION 1 @a", b"*2\r\n$1\r\na\r\n$1\r\nb\r\n"),
        ("ZINTERCARD 1 @a", b":2\r\n"),
        ("ZRANDMEMBER @a 0", b"*0\r\n"),
        ("ZMPOP 1 @a MIN COUNT 0", NOT_A_COUNT),
        ("ZMPOP 1 @none MIN", REFUSED),
    ];
    check_watch("algerr-unseen", "a", &steps, PONG);
    let steps: [Step; 3] = [
        ("ZUNIONSTORE @none 1 @none", b":0\r\n"),
        ("ZDIFFSTORE @none 2 @a @a", b":0\r\n"),
        ("ZINTERSTORE @none 1 @string", WRONG_TYPE),
    ];
    check_watch("algerr-unmade", "none", &steps, PONG);
}

#[test]
fn a_connection_is_usable_after_errors() {
    check(&[
        ("ZUNION 5 algerr-after", SYNTAX),
        ("PING", b"+PONG\r\n"),
        ("ZADD algerr-after 1 a", b":1\r\n"),
        ("ZUNION 1 algerr-after", b"*1\r\n$1\r\na\r\n"),
    ]);
}
