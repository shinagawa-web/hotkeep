use support::{
    Connection, MISSING, OK, array, check, expect_list, hgetall, on_connection, on_connections, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_FINITE: &[u8] = b"-ERR value is NaN or Infinity\r\n";
const TOO_MANY: &[u8] = b"-ERR value is out of range\r\n";
const TOO_SMALL: &[u8] = b"-ERR value is out of range, value must between -9223372036854775807 and 9223372036854775807\r\n";
const OUT_OF_RANGE: &[u8] = b"-ERR index out of range\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";
const RANK_ZERO: &[u8] = b"-ERR RANK can't be zero: use 1 to start from the first match, 2 from the second ... or use negative to start from the end of the list\r\n";
const BAD_COUNT: &[u8] = b"-ERR COUNT can't be negative\r\n";
const BAD_MAXLEN: &[u8] = b"-ERR MAXLEN can't be negative\r\n";
const NO_NUMBERS: [&str; 7] = [
    "x",
    "1.5",
    "+1",
    "01",
    "-0",
    "9223372036854775808",
    "-9223372036854775809",
];

type Step = (&'static str, &'static [u8]);

const WRONG_COUNTS: [&str; 34] = [
    "HINCRBYFLOAT",
    "HINCRBYFLOAT KEY",
    "HINCRBYFLOAT KEY a",
    "HINCRBYFLOAT KEY a 1 2",
    "HSTRLEN",
    "HSTRLEN KEY",
    "HSTRLEN KEY a b",
    "HRANDFIELD",
    "LSET",
    "LSET KEY",
    "LSET KEY 0",
    "LSET KEY x a b",
    "LREM",
    "LREM KEY",
    "LREM KEY 0",
    "LREM KEY x a b",
    "LINSERT",
    "LINSERT KEY BEFORE",
    "LINSERT KEY BEFORE a",
    "LINSERT KEY BAD a b c",
    "LPOS",
    "LPOS KEY",
    "LPUSHX",
    "LPUSHX KEY",
    "RPUSHX",
    "RPUSHX KEY",
    "LMOVE",
    "LMOVE KEY KEY",
    "LMOVE KEY KEY LEFT",
    "LMOVE KEY KEY LEFT RIGHT LEFT",
    "LMOVE KEY KEY BAD",
    "RPOPLPUSH",
    "RPOPLPUSH KEY",
    "RPOPLPUSH KEY KEY KEY",
];

const ERRORS_BEFORE_THE_KEY: [Step; 40] = [
    ("HINCRBYFLOAT KEY a x", NO_FLOAT),
    ("HINCRBYFLOAT KEY a inf", NOT_FINITE),
    ("HRANDFIELD KEY x", NO_NUMBER),
    ("HRANDFIELD KEY x BAD", NO_NUMBER),
    ("HRANDFIELD KEY WITHVALUES", NO_NUMBER),
    ("HRANDFIELD KEY 1 BAD", SYNTAX),
    ("HRANDFIELD KEY 0 BAD", SYNTAX),
    ("HRANDFIELD KEY 1 WITHVALUES 1", SYNTAX),
    ("HRANDFIELD KEY x WITHVALUES 1", NO_NUMBER),
    ("HRANDFIELD KEY -9223372036854775808", TOO_SMALL),
    ("HRANDFIELD KEY 4611686018427387904 WITHVALUES", TOO_MANY),
    ("HRANDFIELD KEY 9223372036854775807 WITHVALUES", TOO_MANY),
    ("HRANDFIELD KEY -4611686018427387905 WITHVALUES", TOO_MANY),
    ("LREM KEY x a", NO_NUMBER),
    ("LREM KEY -9223372036854775808 a", TOO_SMALL),
    ("LINSERT KEY BAD a b", SYNTAX),
    ("LINSERT KEY LEFT a b", SYNTAX),
    ("LPOS KEY a BAD", SYNTAX),
    ("LPOS KEY a BAD 1", SYNTAX),
    ("LPOS KEY a RANK", SYNTAX),
    ("LPOS KEY a COUNT", SYNTAX),
    ("LPOS KEY a MAXLEN", SYNTAX),
    ("LPOS KEY a RANK 1 COUNT", SYNTAX),
    ("LPOS KEY a RANK 0", RANK_ZERO),
    ("LPOS KEY a RANK x", NO_NUMBER),
    ("LPOS KEY a RANK -9223372036854775808", TOO_SMALL),
    ("LPOS KEY a COUNT -1", BAD_COUNT),
    ("LPOS KEY a COUNT x", BAD_COUNT),
    ("LPOS KEY a MAXLEN -1", BAD_MAXLEN),
    ("LPOS KEY a MAXLEN x", BAD_MAXLEN),
    ("LPOS KEY a RANK 0 COUNT -1", RANK_ZERO),
    ("LPOS KEY a COUNT -1 RANK 0", BAD_COUNT),
    ("LPOS KEY a MAXLEN -1 COUNT -1", BAD_MAXLEN),
    ("LPOS KEY a RANK 0 BAD 1", RANK_ZERO),
    ("LPOS KEY a BAD 1 RANK 0", SYNTAX),
    ("LPOS KEY a RANK 0 RANK 1", RANK_ZERO),
    ("LMOVE KEY KEY BAD LEFT", SYNTAX),
    ("LMOVE KEY KEY LEFT BAD", SYNTAX),
    ("LMOVE KEY other BEFORE AFTER", SYNTAX),
    ("LMOVE KEY other 0 -1", SYNTAX),
];

const LIST_COMMANDS: [Step; 14] = [
    ("LSET KEY 0 a", WRONG_TYPE),
    ("LSET KEY x a", WRONG_TYPE),
    ("LREM KEY 0 a", WRONG_TYPE),
    ("LINSERT KEY BEFORE a b", WRONG_TYPE),
    ("LINSERT KEY AFTER a b", WRONG_TYPE),
    ("LPOS KEY a", WRONG_TYPE),
    ("LPOS KEY a RANK 1 COUNT 0 MAXLEN 1", WRONG_TYPE),
    ("LPUSHX KEY a", WRONG_TYPE),
    ("RPUSHX KEY a b", WRONG_TYPE),
    ("LMOVE KEY wrong-new LEFT RIGHT", WRONG_TYPE),
    ("LMOVE KEY KEY LEFT RIGHT", WRONG_TYPE),
    ("RPOPLPUSH KEY wrong-new", WRONG_TYPE),
    ("RPOPLPUSH KEY KEY", WRONG_TYPE),
    ("EXISTS wrong-new", b":0\r\n"),
];

const HASH_COMMANDS: [Step; 8] = [
    ("HINCRBYFLOAT KEY a 1", WRONG_TYPE),
    ("HSTRLEN KEY a", WRONG_TYPE),
    ("HRANDFIELD KEY", WRONG_TYPE),
    ("HRANDFIELD KEY 0", WRONG_TYPE),
    ("HRANDFIELD KEY 1", WRONG_TYPE),
    ("HRANDFIELD KEY -1", WRONG_TYPE),
    ("HRANDFIELD KEY 1 WITHVALUES", WRONG_TYPE),
    ("HRANDFIELD KEY 0 WITHVALUES", WRONG_TYPE),
];

fn run_on(connection: &mut Connection, key: &str, steps: &[Step]) {
    for (line, reply) in steps {
        run(connection, &line.replace("KEY", key), reply);
    }
}

fn count_error(line: &str) -> Vec<u8> {
    let name = line.split(' ').next().unwrap().to_lowercase();
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn numbers(count: usize) -> Vec<String> {
    (0..count).map(|number| number.to_string()).collect()
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        run(connection, "SET count-string value", OK);
        run(connection, "RPUSH count-list a b", b":2\r\n");
        run(connection, "HSET count-hash a 1", b":1\r\n");
        for key in ["count-missing", "count-string", "count-list", "count-hash"] {
            for line in WRONG_COUNTS {
                run(connection, &line.replace("KEY", key), &count_error(line));
            }
        }
        run(connection, "EXISTS count-missing", b":0\r\n");
        run(connection, "GET count-string", b"$5\r\nvalue\r\n");
        expect_list(connection, b"count-list", &["a", "b"]);
        hgetall(connection, b"count-hash", &[("a", "1")]);
    });
}

#[test]
fn bad_arguments_are_found_before_the_key_is_read() {
    on_connection(|connection| {
        run(connection, "SET first-string value", OK);
        run(connection, "RPUSH first-list a b", b":2\r\n");
        run(connection, "HSET first-hash a 1", b":1\r\n");
        for key in ["first-missing", "first-string", "first-list", "first-hash"] {
            run_on(connection, key, &ERRORS_BEFORE_THE_KEY);
        }
        run(connection, "EXISTS first-missing other", b":0\r\n");
        run(connection, "GET first-string", b"$5\r\nvalue\r\n");
        expect_list(connection, b"first-list", &["a", "b"]);
        hgetall(connection, b"first-hash", &[("a", "1")]);
    });
}

#[test]
fn bad_numbers() {
    on_connection(|connection| {
        run(connection, "RPUSH numbers a b", b":2\r\n");
        run(connection, "HSET numbers-hash a 1", b":1\r\n");
        for number in NO_NUMBERS {
            for (line, reply) in [
                ("LSET numbers NUMBER x", NO_NUMBER),
                ("LSET numbers-missing NUMBER x", NO_KEY),
                ("LREM numbers NUMBER a", NO_NUMBER),
                ("LPOS numbers a RANK NUMBER", NO_NUMBER),
                ("LPOS numbers a COUNT NUMBER", BAD_COUNT),
                ("LPOS numbers a MAXLEN NUMBER", BAD_MAXLEN),
                ("HRANDFIELD numbers-hash NUMBER", NO_NUMBER),
                ("HRANDFIELD numbers-hash NUMBER WITHVALUES", NO_NUMBER),
            ] {
                run(connection, &line.replace("NUMBER", number), reply);
            }
        }
        run(connection, "LSET numbers 2 x", OUT_OF_RANGE);
        run(connection, "LSET numbers -3 x", OUT_OF_RANGE);
        expect_list(connection, b"numbers", &["a", "b"]);
    });
}

#[test]
fn list_commands_on_other_types() {
    on_connection(|connection| {
        run(connection, "SET wrong-string 5", OK);
        run(connection, "HSET wrong-hash 0 5 a 6", b":2\r\n");
        run(connection, "SADD wrong-set a", b":1\r\n");
        run(connection, "ZADD wrong-sorted 1 a", b":1\r\n");
        for key in ["wrong-string", "wrong-hash", "wrong-set", "wrong-sorted"] {
            run_on(connection, key, &LIST_COMMANDS);
        }
        run(connection, "GET wrong-string", b"$1\r\n5\r\n");
        hgetall(connection, b"wrong-hash", &[("0", "5"), ("a", "6")]);
        run(connection, "SMEMBERS wrong-set", &array(&["a"]));
        run(connection, "ZSCORE wrong-sorted a", b"$1\r\n1\r\n");
    });
}

#[test]
fn hash_commands_on_other_types() {
    on_connection(|connection| {
        run(connection, "SET other-string 5", OK);
        run(connection, "RPUSH other-list a 1", b":2\r\n");
        run(connection, "SADD other-set a", b":1\r\n");
        run(connection, "ZADD other-sorted 1 a", b":1\r\n");
        for key in ["other-string", "other-list", "other-set", "other-sorted"] {
            run_on(connection, key, &HASH_COMMANDS);
        }
        run(connection, "GET other-string", b"$1\r\n5\r\n");
        expect_list(connection, b"other-list", &["a", "1"]);
        run(connection, "SMEMBERS other-set", &array(&["a"]));
        run(connection, "ZSCORE other-sorted a", b"$1\r\n1\r\n");
    });
}

#[test]
fn moves_to_another_type_change_nothing() {
    on_connection(|connection| {
        run(connection, "SET target-string value", OK);
        run(connection, "HSET target-hash a 1", b":1\r\n");
        for count in [1, 3, 200] {
            let source = format!("target-source-{count}");
            let values = numbers(count);
            let line = format!("RPUSH {source} {}", values.join(" "));
            run(connection, &line, format!(":{count}\r\n").as_bytes());
            for target in ["target-string", "target-hash"] {
                for line in [
                    "LMOVE SOURCE TARGET LEFT LEFT",
                    "LMOVE SOURCE TARGET LEFT RIGHT",
                    "LMOVE SOURCE TARGET RIGHT LEFT",
                    "LMOVE SOURCE TARGET RIGHT RIGHT",
                    "RPOPLPUSH SOURCE TARGET",
                ] {
                    let line = line.replace("TARGET", target);
                    run(connection, &line.replace("SOURCE", &source), WRONG_TYPE);
                    run(connection, &line.replace("SOURCE", "target-none"), MISSING);
                }
            }
            expect_list(connection, source.as_bytes(), &values);
        }
        run(
            connection,
            "LMOVE target-string target-hash LEFT LEFT",
            WRONG_TYPE,
        );
        run(connection, "GET target-string", b"$5\r\nvalue\r\n");
        hgetall(connection, b"target-hash", &[("a", "1")]);
        run(connection, "EXISTS target-none", b":0\r\n");
    });
}

#[test]
fn moves_from_another_type_change_nothing() {
    check(&[
        ("SET source-string value", OK),
        ("RPUSH source-target a b", b":2\r\n"),
        ("LMOVE source-string source-target LEFT LEFT", WRONG_TYPE),
        ("RPOPLPUSH source-string source-target", WRONG_TYPE),
        ("GET source-string", b"$5\r\nvalue\r\n"),
        ("LRANGE source-target 0 -1", &array(&["a", "b"])),
    ]);
}

#[test]
fn inside_a_transaction() {
    let steps: [(&str, &[u8]); 23] = [
        ("RPUSH inside a b c", b":3\r\n"),
        ("LSET inside 0 d", OK),
        ("LSET inside 9 d", OUT_OF_RANGE),
        ("LINSERT inside AFTER b e", b":4\r\n"),
        ("LINSERT inside BAD b e", SYNTAX),
        ("LREM inside 0 b", b":1\r\n"),
        ("LREM inside x b", NO_NUMBER),
        ("LPOS inside e", b":1\r\n"),
        ("LPOS inside e COUNT 0", b"*1\r\n:1\r\n"),
        ("LPOS inside e BAD", SYNTAX),
        ("LPUSHX inside f", b":4\r\n"),
        ("RPUSHX inside-missing f", b":0\r\n"),
        ("LMOVE inside inside-target LEFT RIGHT", b"$1\r\nf\r\n"),
        ("RPOPLPUSH inside inside-target", b"$1\r\nc\r\n"),
        ("LMOVE inside inside-string LEFT LEFT", WRONG_TYPE),
        ("LRANGE inside 0 -1", &array(&["d", "e"])),
        ("LRANGE inside-target 0 -1", &array(&["c", "f"])),
        ("HINCRBYFLOAT inside-hash a 1.5", b"$3\r\n1.5\r\n"),
        ("HINCRBYFLOAT inside-hash a x", NO_FLOAT),
        ("HSTRLEN inside-hash a", b":3\r\n"),
        ("HRANDFIELD inside-hash", b"$1\r\na\r\n"),
        ("HRANDFIELD inside-hash 2 WITHVALUES", &array(&["a", "1.5"])),
        ("HRANDFIELD inside-hash 1 2 3 4", SYNTAX),
    ];
    on_connection(|connection| {
        run(connection, "SET inside-string value", OK);
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        let replies = [b"*23\r\n", &replies.concat()[..]].concat();
        run(connection, "EXEC", &replies);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    on_connection(|connection| {
        for line in WRONG_COUNTS {
            run(connection, "MULTI", OK);
            run(connection, "RPUSH aborted a", QUEUED);
            let wrong = line.replace("KEY", "aborted");
            run(connection, &wrong, &count_error(line));
            run(connection, "EXEC", ABORTED);
        }
        run(connection, "EXISTS aborted", b":0\r\n");
    });
}

fn check_watched(name: &str, steps: &[Step], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (number, (line, reply)) in steps.iter().enumerate() {
            for watched in ["list", "large", "hash"] {
                if (watched == "hash") != line.starts_with('H') {
                    continue;
                }
                println!("{line} on {watched}");
                let key = format!("{name}-{number}-{watched}");
                let set = match watched {
                    "list" => format!("RPUSH {key} a b a"),
                    "large" => format!("RPUSH {key} a b a{}", " c".repeat(200)),
                    _ => format!("HSET {key} a 1 b 2 c 3"),
                };
                let length = if watched == "large" { 203 } else { 3 };
                run(watcher, &set, format!(":{length}\r\n").as_bytes());
                let other_key = format!("{key}-other");
                run(watcher, &format!("RPUSH {other_key} q r"), b":2\r\n");
                run(watcher, &format!("WATCH {key}"), OK);
                let line = line.replace("KEY", &key).replace("OTHER", &other_key);
                let reply = String::from_utf8_lossy(reply);
                let reply = reply.replace("LENGTH", &(length + 1).to_string());
                run(other, &line, reply.as_bytes());
                run(watcher, "MULTI", OK);
                run(watcher, "PING", QUEUED);
                run(watcher, "EXEC", result);
            }
        }
    });
}

#[test]
fn watch_sees_changes() {
    check_watched(
        "watch-changed",
        &[
            ("LSET KEY 0 x", OK),
            ("LSET KEY 0 a", OK),
            ("LREM KEY 0 a", b":2\r\n"),
            ("LINSERT KEY BEFORE a x", b":LENGTH\r\n"),
            ("LPUSHX KEY x", b":LENGTH\r\n"),
            ("RPUSHX KEY x", b":LENGTH\r\n"),
            ("LMOVE KEY OTHER LEFT LEFT", b"$1\r\na\r\n"),
            ("LMOVE OTHER KEY LEFT LEFT", b"$1\r\nq\r\n"),
            ("RPOPLPUSH OTHER KEY", b"$1\r\nr\r\n"),
            ("LMOVE KEY KEY LEFT RIGHT", b"$1\r\na\r\n"),
            ("LMOVE KEY KEY LEFT LEFT", b"$1\r\na\r\n"),
            ("HINCRBYFLOAT KEY a 0.5", b"$3\r\n1.5\r\n"),
            ("HINCRBYFLOAT KEY a 0", b"$1\r\n1\r\n"),
        ],
        REFUSED,
    );
}

#[test]
fn watch_does_not_see_what_changes_nothing() {
    check_watched(
        "watch-same",
        &[
            ("LSET KEY 900 x", OUT_OF_RANGE),
            ("LREM KEY 0 none", b":0\r\n"),
            ("LINSERT KEY BEFORE none x", b":-1\r\n"),
            ("LPOS KEY a", b":0\r\n"),
            ("LMOVE missing KEY LEFT LEFT", MISSING),
            ("RPOPLPUSH missing KEY", MISSING),
            ("LMOVE KEY OTHER LEFT BAD", SYNTAX),
            ("HINCRBYFLOAT KEY a x", NO_FLOAT),
            ("HSTRLEN KEY a", b":1\r\n"),
            ("HRANDFIELD KEY 0", b"*0\r\n"),
        ],
        PONG,
    );
}

#[test]
fn watch_on_missing_keys_and_the_last_value() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (number, (start, line, reply, result)) in [
            ("EXISTS KEY", "LPUSHX KEY a", &b":0\r\n"[..], PONG),
            ("EXISTS KEY", "RPUSHX KEY a", b":0\r\n", PONG),
            ("EXISTS KEY", "LREM KEY 0 a", b":0\r\n", PONG),
            ("EXISTS KEY", "RPOPLPUSH KEY KEY", MISSING, PONG),
            (
                "EXISTS KEY",
                "HINCRBYFLOAT KEY a 1",
                b"$1\r\n1\r\n",
                REFUSED,
            ),
            (
                "EXISTS KEY",
                "RPOPLPUSH watch-values KEY",
                b"$1\r\nv\r\n",
                REFUSED,
            ),
            ("RPUSH KEY a", "LREM KEY 1 a", b":1\r\n", REFUSED),
            (
                "RPUSH KEY a",
                "RPOPLPUSH KEY watch-all",
                b"$1\r\na\r\n",
                REFUSED,
            ),
            ("RPUSH KEY a", "RPOPLPUSH KEY KEY", b"$1\r\na\r\n", REFUSED),
            (
                "RPUSH KEY a",
                "RPOPLPUSH KEY watch-string",
                WRONG_TYPE,
                PONG,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            println!("{line}");
            let key = format!("watch-last-{number}");
            run(watcher, "SET watch-string value", OK);
            let there: &[u8] = if start.starts_with("EXISTS") {
                b":0\r\n"
            } else {
                b":1\r\n"
            };
            run(watcher, &start.replace("KEY", &key), there);
            if line.contains("watch-values") {
                run(watcher, "RPUSH watch-values v v", b":2\r\n");
            }
            run(watcher, &format!("WATCH {key}"), OK);
            run(other, &line.replace("KEY", &key), reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", result);
        }
    });
}
