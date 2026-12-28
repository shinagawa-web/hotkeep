use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_list, on_connection, request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const NO_ARRAY: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const TOO_LARGE: &str = "9223372036854775808";
const TOO_SMALL: &str = "-9223372036854775809";
const NO_NUMBERS: [&str; 7] = ["x", "1.5", "+1", "01", "-0", TOO_LARGE, TOO_SMALL];

fn letters(text: &str) -> Vec<&str> {
    text.split_terminator("").skip(1).collect()
}

fn check_list(key: &str, values: &str) {
    on_connection(|connection| expect_list(connection, key.as_bytes(), &letters(values)));
}

fn run_all(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        run(connection, line, reply);
    }
}

fn ranges() -> Vec<(String, &'static str)> {
    [
        ("0 -1", "abcde"),
        ("0 0", "a"),
        ("1 3", "bcd"),
        ("4 4", "e"),
        ("-2 -1", "de"),
        ("-4 2", "bc"),
        ("-5 -5", "a"),
        ("0 -6", ""),
        ("3 1", ""),
        ("-1 -3", ""),
        ("0 5", "abcde"),
        ("2 100", "cde"),
        ("-100 1", "ab"),
        ("5 10", ""),
        ("-100 -50", ""),
    ]
    .map(|(range, values)| (range.to_string(), values))
    .into_iter()
    .chain([
        (format!("{SMALLEST} {LARGEST}"), "abcde"),
        (format!("{LARGEST} {SMALLEST}"), ""),
        (format!("{LARGEST} {LARGEST}"), ""),
        (format!("{SMALLEST} {SMALLEST}"), ""),
        (format!("1 {LARGEST}"), "bcde"),
        (format!("{SMALLEST} -4"), "ab"),
    ])
    .collect()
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
fn missing_key() {
    check(&[
        ("LLEN list-missing", b":0\r\n"),
        ("LPOP list-missing", MISSING),
        ("RPOP list-missing", MISSING),
        ("LRANGE list-missing 0 -1", EMPTY),
        ("LINDEX list-missing 0", MISSING),
        ("LINDEX list-missing -1", MISSING),
        ("LTRIM list-missing 0 -1", OK),
        ("EXISTS list-missing", b":0\r\n"),
    ]);
}

#[test]
fn rpush_adds_at_the_end() {
    check(&[
        ("RPUSH list-rpush a", b":1\r\n"),
        ("RPUSH list-rpush b", b":2\r\n"),
        ("RPUSH list-rpush c d e", b":5\r\n"),
        ("LLEN list-rpush", b":5\r\n"),
        ("EXISTS list-rpush", b":1\r\n"),
    ]);
    check_list("list-rpush", "abcde");
}

#[test]
fn lpush_adds_at_the_front() {
    check(&[
        ("LPUSH list-lpush a", b":1\r\n"),
        ("LPUSH list-lpush b", b":2\r\n"),
        ("LPUSH list-lpush c d e", b":5\r\n"),
        ("LLEN list-lpush", b":5\r\n"),
    ]);
    check_list("list-lpush", "edcba");
}

#[test]
fn pushes_at_both_ends() {
    check(&[
        ("LPUSH list-both b a", b":2\r\n"),
        ("RPUSH list-both c d", b":4\r\n"),
        ("LPUSH list-both z", b":5\r\n"),
    ]);
    check_list("list-both", "zabcd");
}

#[test]
fn pops_without_a_count() {
    check(&[
        ("RPUSH list-pop a b c d", b":4\r\n"),
        ("LPOP list-pop", b"$1\r\na\r\n"),
        ("RPOP list-pop", b"$1\r\nd\r\n"),
        ("LLEN list-pop", b":2\r\n"),
        ("RPOP list-pop", b"$1\r\nc\r\n"),
        ("LPOP list-pop", b"$1\r\nb\r\n"),
        ("LPOP list-pop", MISSING),
        ("RPOP list-pop", MISSING),
    ]);
}

#[test]
fn pops_with_a_count() {
    check(&[
        ("RPUSH list-count a b c d e f g", b":7\r\n"),
        ("LPOP list-count 1", &array(&["a"])),
        ("LPOP list-count 2", &array(&["b", "c"])),
        ("RPOP list-count 1", &array(&["g"])),
        ("RPOP list-count 2", &array(&["f", "e"])),
        ("LLEN list-count", b":1\r\n"),
        ("LPOP list-count 1", &array(&["d"])),
        ("EXISTS list-count", b":0\r\n"),
    ]);
}

#[test]
fn pops_with_a_count_of_0() {
    check(&[
        ("RPUSH list-zero a b", b":2\r\n"),
        ("LPOP list-zero 0", EMPTY),
        ("RPOP list-zero 0", EMPTY),
    ]);
    check_list("list-zero", "ab");
}

#[test]
fn pops_with_a_count_larger_than_the_list() {
    on_connection(|connection| {
        for (command, values) in [("LPOP", ["a", "b", "c"]), ("RPOP", ["c", "b", "a"])] {
            for count in ["3", "4", "1000", LARGEST] {
                let key = format!("list-larger-{command}-{count}");
                run_all(
                    connection,
                    &[
                        (&format!("RPUSH {key} a b c"), b":3\r\n"),
                        (&format!("{command} {key} {count}"), &array(&values)),
                        (&format!("EXISTS {key}"), b":0\r\n"),
                    ],
                );
            }
        }
    });
}

#[test]
fn pops_with_a_wrong_count() {
    check(&[("RPUSH list-wrong-count a b", b":2\r\n")]);
    on_connection(|connection| {
        for command in ["LPOP", "RPOP"] {
            for count in NO_NUMBERS.into_iter().chain(["-1", SMALLEST]) {
                run_all(
                    connection,
                    &[
                        (&format!("{command} list-wrong-count {count}"), NOT_A_COUNT),
                        (&format!("{command} list-none {count}"), NOT_A_COUNT),
                    ],
                );
            }
        }
    });
    check_list("list-wrong-count", "ab");
}

#[test]
fn pops_with_a_count_on_a_missing_key() {
    on_connection(|connection| {
        for command in ["LPOP", "RPOP"] {
            for count in ["0", "1", "5", LARGEST] {
                run_all(
                    connection,
                    &[(&format!("{command} list-nothing {count}"), NO_ARRAY)],
                );
            }
        }
    });
}

#[test]
fn lrange() {
    check(&[("RPUSH list-range a b c d e", b":5\r\n")]);
    on_connection(|connection| {
        for (range, values) in ranges() {
            run_all(
                connection,
                &[(
                    &format!("LRANGE list-range {range}"),
                    &array(&letters(values)),
                )],
            );
        }
    });
}

#[test]
fn lindex() {
    check(&[("RPUSH list-index a b c", b":3\r\n")]);
    on_connection(|connection| {
        for (position, reply) in [
            ("0", &b"$1\r\na\r\n"[..]),
            ("1", b"$1\r\nb\r\n"),
            ("2", b"$1\r\nc\r\n"),
            ("3", MISSING),
            ("-1", b"$1\r\nc\r\n"),
            ("-3", b"$1\r\na\r\n"),
            ("-4", MISSING),
            (LARGEST, MISSING),
            (SMALLEST, MISSING),
        ] {
            run_all(
                connection,
                &[(&format!("LINDEX list-index {position}"), reply)],
            );
        }
    });
}

#[test]
fn ltrim() {
    on_connection(|connection| {
        for (number, (range, values)) in ranges().into_iter().enumerate() {
            let key = format!("list-trim-{number}");
            let left = if values.is_empty() {
                b":0\r\n"
            } else {
                b":1\r\n"
            };
            run_all(
                connection,
                &[
                    (&format!("RPUSH {key} a b c d e"), b":5\r\n"),
                    (&format!("LTRIM {key} {range}"), OK),
                    (&format!("LRANGE {key} 0 -1"), &array(&letters(values))),
                    (&format!("EXISTS {key}"), left),
                ],
            );
        }
    });
}

#[test]
fn positions_that_are_no_numbers() {
    check(&[("RPUSH list-positions a b", b":2\r\n")]);
    on_connection(|connection| {
        for position in NO_NUMBERS {
            run_all(
                connection,
                &[
                    (&format!("LINDEX list-positions {position}"), NOT_A_NUMBER),
                    (&format!("LRANGE list-positions {position} 1"), NOT_A_NUMBER),
                    (&format!("LRANGE list-positions 0 {position}"), NOT_A_NUMBER),
                    (&format!("LTRIM list-positions {position} 1"), NOT_A_NUMBER),
                    (&format!("LTRIM list-positions 0 {position}"), NOT_A_NUMBER),
                ],
            );
        }
    });
    check_list("list-positions", "ab");
}

#[test]
fn the_key_goes_with_its_last_value() {
    on_connection(|connection| {
        for (number, last) in ["LPOP", "RPOP", "LPOP 1", "RPOP 9", "LTRIM 1 0"]
            .into_iter()
            .enumerate()
        {
            let key = format!("list-last-{number}");
            let (command, arguments) = last.split_once(' ').unwrap_or((last, ""));
            let line = format!("{command} {key} {arguments}");
            let reply = match last {
                "LTRIM 1 0" => OK.to_vec(),
                "LPOP" | "RPOP" => bulk(b"a"),
                _ => array(&["a"]),
            };
            run_all(
                connection,
                &[
                    (&format!("RPUSH {key} a"), b":1\r\n"),
                    (line.trim_end(), &reply),
                    (&format!("EXISTS {key}"), b":0\r\n"),
                    (&format!("LLEN {key}"), b":0\r\n"),
                    (&format!("SET {key} value NX"), OK),
                    (&format!("GET {key}"), b"$5\r\nvalue\r\n"),
                ],
            );
        }
    });
}

#[test]
fn equal_values() {
    check(&[
        ("RPUSH list-equal a a b a", b":4\r\n"),
        ("LPUSH list-equal a", b":5\r\n"),
        ("LPOP list-equal", b"$1\r\na\r\n"),
    ]);
    check_list("list-equal", "aaba");
}

#[test]
fn values_that_are_numbers() {
    let values = ["0", "-1", "007", "1.0", LARGEST, SMALLEST, TOO_LARGE, "+5"];
    on_connection(|connection| {
        let line = format!("RPUSH list-numbers {}", values.join(" "));
        run(connection, &line, b":8\r\n");
        expect_list(connection, b"list-numbers", &values);
        run(connection, "LINDEX list-numbers 2", b"$3\r\n007\r\n");
        run(connection, "RPOP list-numbers", b"$2\r\n+5\r\n");
    });
}

#[test]
fn empty_names_and_values() {
    on_connection(|connection| {
        let push = request(&[b"RPUSH", b"", b"", b"a", b""]);
        exchange(connection, &push, b":3\r\n");
        expect_list(connection, b"", &["", "a", ""]);
        exchange(connection, &request(&[b"LINDEX", b"", b"0"]), &bulk(b""));
        exchange(connection, &request(&[b"LPOP", b""]), &bulk(b""));
        exchange(connection, &request(&[b"LLEN", b""]), b":2\r\n");
    });
}

#[test]
fn binary_names_and_values() {
    let every: Vec<u8> = (0..=255).collect();
    let values: [&[u8]; 4] = [&every, b"$-1\r\n", b"\0", b"\xfe\x80\r\n"];
    on_connection(|connection| {
        let mut words: Vec<&[u8]> = vec![b"RPUSH", &every];
        words.extend(values);
        exchange(connection, &request(&words), b":4\r\n");
        expect_list(connection, &every, &values);
        let index = request(&[b"LINDEX", &every, b"0"]);
        exchange(connection, &index, &bulk(&every));
        let pop = request(&[b"RPOP", &every, b"2"]);
        exchange(connection, &pop, &array(&[values[3], values[2]]));
    });
}

#[test]
fn values_of_many_sizes() {
    let sizes = [1, 63, 64, 127, 128, 4095, 4096, 8191, 8192, 16_384, 70_000];
    let values: Vec<_> = sizes.iter().map(|size| vec![b'v'; *size]).collect();
    on_connection(|connection| {
        for (number, value) in values.iter().enumerate() {
            let push = request(&[b"RPUSH", b"list-sizes", value]);
            let reply = format!(":{}\r\n", number + 1);
            exchange(connection, &push, reply.as_bytes());
        }
        expect_list(connection, b"list-sizes", &values);
        for value in &values {
            exchange(
                connection,
                &request(&[b"LPOP", b"list-sizes"]),
                &bulk(value),
            );
        }
    });
}

#[test]
fn small_letters() {
    check(&[
        ("rpush list-small b c d", b":3\r\n"),
        ("lpush list-small a A", b":5\r\n"),
        ("llen list-small", b":5\r\n"),
        ("lpop list-small", b"$1\r\nA\r\n"),
        ("rpop list-small 1", &array(&["d"])),
        ("lindex list-small 0", b"$1\r\na\r\n"),
        ("ltrim list-small 1 -1", OK),
        ("lRange list-small 0 -1", &array(&["b", "c"])),
    ]);
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"RPUSH list-inline a b\r\n", b":2\r\n");
        exchange(connection, b"LPOP list-inline\r\n", b"$1\r\na\r\n");
    });
}

#[test]
fn on_another_connection() {
    check(&[("RPUSH list-shared a b", b":2\r\n")]);
    check_list("list-shared", "ab");
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("RPUSH list-hello a b c d", &b":4\r\n"[..]),
            ("LRANGE list-hello 0 -1", &array(&["a", "b", "c", "d"])),
            ("LRANGE list-hello 9 9", EMPTY),
            ("LINDEX list-hello 0", b"$1\r\na\r\n"),
            ("LINDEX list-hello 9", NULL),
            ("LPOP list-hello", b"$1\r\na\r\n"),
            ("LPOP list-hello 0", EMPTY),
            ("RPOP list-hello 2", &array(&["d", "c"])),
            ("LTRIM list-hello 1 0", OK),
            ("LLEN list-hello", b":0\r\n"),
            ("LPOP list-hello", NULL),
            ("RPOP list-hello", NULL),
            ("LPOP list-hello 0", NULL),
            ("LPOP list-hello 2", NULL),
            ("RPOP list-hello 2", NULL),
            ("LINDEX list-hello 0", NULL),
            ("LRANGE list-hello 0 -1", EMPTY),
        ] {
            run(connection, line, reply);
        }
    });
}
