use support::{
    Connection, OK, array, check, exchange, expect_list, expect_set, on_connection, request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_AN_INTEGER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR One or more scores can't be converted into double\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const COMMANDS: [&str; 4] = ["SORT", "SORT_RO", "sort", "sort_ro"];
const SIZE: usize = 1000;

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn integer(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn expect_sorted(connection: &mut Connection, key: &str, sorts: &[(&str, &str)]) {
    for command in COMMANDS {
        for (options, expected) in sorts {
            let line = format!("{command} {key} {options}");
            run(connection, line.trim_end(), &words(expected));
        }
    }
}

fn mixed() -> Vec<usize> {
    (0..SIZE).map(|number| number * 7 % SIZE).collect()
}

fn texts(numbers: impl IntoIterator<Item = usize>) -> Vec<String> {
    numbers
        .into_iter()
        .map(|number| number.to_string())
        .collect()
}

#[test]
fn numbers_of_a_list() {
    on_connection(|connection| {
        run(connection, "RPUSH numbers 3 1 2 10 -5 1.5", b":6\r\n");
        let sorts = [
            ("", "-5 1 1.5 2 3 10"),
            ("ASC", "-5 1 1.5 2 3 10"),
            ("DESC", "10 3 2 1.5 1 -5"),
            ("desc", "10 3 2 1.5 1 -5"),
            ("ALPHA", "-5 1 1.5 10 2 3"),
            ("alpha DESC", "3 2 10 1.5 1 -5"),
            ("DESC ALPHA", "3 2 10 1.5 1 -5"),
        ];
        expect_sorted(connection, "numbers", &sorts);
        let values = ["3", "1", "2", "10", "-5", "1.5"];
        expect_list(connection, b"numbers", &values);
    });
}

#[test]
fn the_last_of_two_orders_counts() {
    on_connection(|connection| {
        run(connection, "RPUSH orders 3 1 2", b":3\r\n");
        let sorts = [
            ("ASC DESC", "3 2 1"),
            ("DESC ASC", "1 2 3"),
            ("DESC DESC", "3 2 1"),
            ("ALPHA ALPHA", "1 2 3"),
        ];
        expect_sorted(connection, "orders", &sorts);
    });
}

#[test]
fn limits() {
    on_connection(|connection| {
        run(connection, "RPUSH limits 5 3 1 4 2", b":5\r\n");
        let sorts = [
            ("LIMIT 0 2", "1 2"),
            ("limit 1 3", "2 3 4"),
            ("LIMIT 3 10", "4 5"),
            ("LIMIT 0 5", "1 2 3 4 5"),
            ("LIMIT 1 2 DESC", "4 3"),
            ("DESC ALPHA LIMIT 0 1", "5"),
            ("LIMIT 2 0", ""),
            ("LIMIT 5 1", ""),
            ("LIMIT 100 1", ""),
            ("LIMIT -1 2", "1 2"),
            ("LIMIT 1 -1", "2 3 4 5"),
            ("LIMIT -3 -1", "1 2 3 4 5"),
            ("LIMIT 1 2 LIMIT 0 1", "1"),
            ("LIMIT 9223372036854775807 9223372036854775807", ""),
        ];
        expect_sorted(connection, "limits", &sorts);
    });
}

#[test]
fn members_of_a_set() {
    on_connection(|connection| {
        run(connection, "SADD plain-set 3 1 2 20", b":4\r\n");
        let sorts = [
            ("", "1 2 3 20"),
            ("DESC", "20 3 2 1"),
            ("ALPHA", "1 2 20 3"),
            ("DESC LIMIT 1 2", "3 2"),
        ];
        expect_sorted(connection, "plain-set", &sorts);
        expect_set(connection, b"plain-set", &["1", "2", "3", "20"]);
        run(connection, "SADD word-set pear apple fig", b":3\r\n");
        let sorts = [
            ("ALPHA", "apple fig pear"),
            ("ALPHA DESC", "pear fig apple"),
        ];
        expect_sorted(connection, "word-set", &sorts);
    });
}

#[test]
fn members_of_a_sorted_set_without_their_scores() {
    on_connection(|connection| {
        run(connection, "ZADD scored 1 30 2 20 3 100", b":3\r\n");
        let sorts = [
            ("", "20 30 100"),
            ("DESC", "100 30 20"),
            ("ALPHA", "100 20 30"),
            ("LIMIT 1 1", "30"),
        ];
        expect_sorted(connection, "scored", &sorts);
        run(connection, "ZRANGE scored 0 -1", &words("30 20 100"));
    });
}

#[test]
fn elements_that_occur_more_than_once() {
    on_connection(|connection| {
        run(connection, "RPUSH twice 2 1 2 1 2", b":5\r\n");
        let sorts = [
            ("", "1 1 2 2 2"),
            ("DESC", "2 2 2 1 1"),
            ("ALPHA", "1 1 2 2 2"),
            ("LIMIT 1 2", "1 2"),
        ];
        expect_sorted(connection, "twice", &sorts);
        run(connection, "RPUSH same a a a", b":3\r\n");
        expect_sorted(connection, "same", &[("ALPHA DESC", "a a a")]);
    });
}

#[test]
fn spellings_of_numbers() {
    on_connection(|connection| {
        run(connection, "RPUSH spellings 1e2 0x10 5 +3 -.5", b":5\r\n");
        let sorts = [("", "-.5 +3 5 0x10 1e2"), ("DESC", "1e2 0x10 5 +3 -.5")];
        expect_sorted(connection, "spellings", &sorts);
        run(connection, "RPUSH endless inf 1 -inf 0", b":4\r\n");
        let sorts = [("", "-inf 0 1 inf"), ("DESC", "inf 1 0 -inf")];
        expect_sorted(connection, "endless", &sorts);
        let push = request(&[b"RPUSH", b"spaced", b"2", b" 1", b"0"]);
        exchange(connection, &push, b":3\r\n");
        run(connection, "SORT spaced", &array(&["0", " 1", "2"]));
    });
}

#[test]
fn elements_that_are_not_numbers() {
    on_connection(|connection| {
        for (number, value) in ["a", "", "1x", "nan", "1e400", "1 ", "1,5"]
            .iter()
            .enumerate()
        {
            let key = format!("not-numbers-{number}");
            let push = request(&[b"RPUSH", key.as_bytes(), b"1", value.as_bytes(), b"2"]);
            exchange(connection, &push, b":3\r\n");
            for command in COMMANDS {
                for options in ["", " DESC", " LIMIT 0 0", " LIMIT 10 1", " GET #"] {
                    let line = format!("{command} {key}{options}");
                    run(connection, &line, NOT_A_NUMBER);
                }
            }
        }
    });
    check(&[
        ("SADD not-numbers-set 1 a", b":2\r\n"),
        ("SORT not-numbers-set", NOT_A_NUMBER),
        ("ZADD not-numbers-zset 1 1 2 a", b":2\r\n"),
        ("SORT not-numbers-zset", NOT_A_NUMBER),
        ("RPUSH not-numbers-one a", b":1\r\n"),
        ("SORT not-numbers-one", NOT_A_NUMBER),
    ]);
}

#[test]
fn letters_are_sorted_by_their_bytes() {
    on_connection(|connection| {
        let values: [&[u8]; 8] = [b"b", b"B", b"", b"aa", b"a", b"A", b"\xff", "é".as_bytes()];
        let sorted: [&[u8]; 8] = [b"", b"A", b"B", b"a", b"aa", b"b", "é".as_bytes(), b"\xff"];
        let push = [&[b"RPUSH".as_slice(), b"letters"], values.as_slice()].concat();
        exchange(connection, &request(&push), b":8\r\n");
        run(connection, "SORT letters ALPHA", &array(&sorted));
        let turned: Vec<_> = sorted.into_iter().rev().collect();
        run(connection, "SORT letters ALPHA DESC", &array(&turned));
    });
}

#[test]
fn many_elements() {
    let push = |command: &str, key: &str| format!("{command} {key} {}", texts(mixed()).join(" "));
    let sorted = texts(0..SIZE);
    let turned = texts((0..SIZE).rev());
    let mut by_letters = sorted.clone();
    by_letters.sort();
    on_connection(|connection| {
        for (command, key) in [("RPUSH", "many-list"), ("SADD", "many-set")] {
            run(connection, &push(command, key), &integer(SIZE));
            run(connection, &format!("SORT {key}"), &array(&sorted));
            run(connection, &format!("SORT {key} DESC"), &array(&turned));
            run(
                connection,
                &format!("SORT {key} ALPHA"),
                &array(&by_letters),
            );
            for start in [0, 1, 499, 990] {
                let line = format!("SORT {key} LIMIT {start} 20");
                let end = SIZE.min(start + 20);
                run(connection, &line, &array(&sorted[start..end]));
                let line = format!("SORT {key} DESC LIMIT {start} 20");
                run(connection, &line, &array(&turned[start..end]));
            }
        }
        expect_list(connection, b"many-list", &texts(mixed()));
    });
}

#[test]
fn a_missing_key_is_empty() {
    on_connection(|connection| {
        for command in COMMANDS {
            for options in [
                "",
                " DESC ALPHA",
                " LIMIT 0 1",
                " BY none-*",
                " BY none GET #",
            ] {
                run(connection, &format!("{command} none{options}"), EMPTY);
            }
        }
        run(connection, "EXISTS none", b":0\r\n");
    });
}

#[test]
fn keys_of_another_type() {
    on_connection(|connection| {
        run(connection, "SET wrong-string 1", OK);
        run(connection, "HSET wrong-hash 1 1", b":1\r\n");
        for command in COMMANDS {
            for key in ["wrong-string", "wrong-hash"] {
                run(connection, &format!("{command} {key}"), WRONG_TYPE);
                run(connection, &format!("{command} {key} BY none"), WRONG_TYPE);
            }
        }
        run(connection, "GET wrong-string", b"$1\r\n1\r\n");
    });
}

#[test]
fn errors_in_options() {
    on_connection(|connection| {
        run(connection, "SET options-string 1", OK);
        run(connection, "RPUSH options-list b a", b":2\r\n");
        for command in COMMANDS {
            for key in ["options-none", "options-string", "options-list"] {
                for (options, reply) in [
                    ("FOO", SYNTAX),
                    ("BY", SYNTAX),
                    ("GET", SYNTAX),
                    ("LIMIT", SYNTAX),
                    ("LIMIT 1", SYNTAX),
                    ("STORE", SYNTAX),
                    ("DESC FOO", SYNTAX),
                    ("FOO LIMIT a b", SYNTAX),
                    ("LIMIT a 1", NOT_AN_INTEGER),
                    ("LIMIT 1 a", NOT_AN_INTEGER),
                    ("LIMIT 1.5 1", NOT_AN_INTEGER),
                    ("LIMIT 0 9223372036854775808", NOT_AN_INTEGER),
                    ("LIMIT a b FOO", NOT_AN_INTEGER),
                ] {
                    run(connection, &format!("{command} {key} {options}"), reply);
                }
            }
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    check(&[
        (
            "SORT",
            b"-ERR wrong number of arguments for 'sort' command\r\n",
        ),
        (
            "sort_ro",
            b"-ERR wrong number of arguments for 'sort_ro' command\r\n",
        ),
    ]);
}

#[test]
fn inside_a_transaction() {
    let exec = [
        b"*5\r\n".to_vec(),
        words("1 2 3"),
        SYNTAX.to_vec(),
        EMPTY.to_vec(),
        NOT_A_NUMBER.to_vec(),
        words("3 2"),
    ];
    check(&[
        ("RPUSH queued 2 3 1", b":3\r\n"),
        ("RPUSH queued-words a", b":1\r\n"),
        ("MULTI", OK),
        ("SORT queued", b"+QUEUED\r\n"),
        ("SORT queued FOO", b"+QUEUED\r\n"),
        ("SORT_RO queued-none", b"+QUEUED\r\n"),
        ("SORT queued-words", b"+QUEUED\r\n"),
        ("SORT_RO queued DESC LIMIT 0 2", b"+QUEUED\r\n"),
        ("EXEC", &exec.concat()),
        ("MULTI", OK),
        (
            "SORT",
            b"-ERR wrong number of arguments for 'sort' command\r\n",
        ),
        (
            "EXEC",
            b"-EXECABORT Transaction discarded because of previous errors.\r\n",
        ),
    ]);
}
