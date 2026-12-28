use support::{
    Connection, OK, array, bulk, check, exchange, expect_members, get, on_connection, request, run,
    set,
};

const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const SAME: &[u8] = b"-ERR source and destination objects are the same\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_32_BITS: &[u8] =
    b"-ERR value is out of range, value must between -2147483648 and 2147483647\r\n";
const NOT_A_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_FINITE: &[u8] = b"-ERR value is NaN or Infinity\r\n";
const BAD_CURSOR: &[u8] = b"-ERR invalid cursor\r\n";

fn found(names: &[&str]) -> Vec<u8> {
    [b"*2\r\n", &*bulk(b"0"), &array(names)].concat()
}

fn walk(connection: &mut Connection, cursor: &str, start: &str, reply: &[u8]) {
    let mut words: Vec<_> = start.split(' ').map(str::as_bytes).collect();
    words.push(cursor.as_bytes());
    if start == "SCAN" {
        words.extend([b"MATCH".as_slice(), b"walk:*", b"COUNT", b"10000"]);
    }
    exchange(connection, &request(&words), reply);
}

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(2);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn finds_empty_name(connection: &mut Connection) -> bool {
    let start = read_line(connection);
    let count: usize = str::from_utf8(&start[1..start.len() - 2])
        .unwrap()
        .parse()
        .unwrap();
    let lines: Vec<_> = (0..2 * count).map(|_| read_line(connection)).collect();
    lines.iter().any(|line| line == b"$0\r\n")
}

fn check_cursors(cursors: &[&str], is_taken: bool) {
    on_connection(|connection| {
        run(connection, "DEL walk:hash walk:set walk:scores", ZERO);
        run(connection, "HSET walk:hash a 1", ONE);
        for cursor in cursors {
            let reply = |names: &[&str]| match is_taken {
                true => found(names),
                false => BAD_CURSOR.to_vec(),
            };
            walk(connection, cursor, "SCAN", &reply(&["walk:hash"]));
            walk(connection, cursor, "HSCAN walk:hash", &reply(&["a", "1"]));
            run(connection, "SADD walk:set a", ONE);
            walk(connection, cursor, "SSCAN walk:set", &reply(&["a"]));
            run(connection, "DEL walk:set", ONE);
            run(connection, "ZADD walk:scores 1 a", ONE);
            walk(connection, cursor, "ZSCAN walk:scores", &reply(&["a", "1"]));
            run(connection, "DEL walk:scores", ONE);
        }
        run(connection, "DEL walk:hash", ONE);
    });
}

#[test]
fn copy_into_database_zero() {
    on_connection(|connection| {
        set(connection, b"copy:old", b"new");
        for options in ["DB 0", "db 0", "DB 0 DB 0"] {
            run(
                connection,
                &format!("COPY copy:old copy:new {options}"),
                ONE,
            );
            get(connection, b"copy:new", &bulk(b"new"));
            set(connection, b"copy:new", b"present");
            run(
                connection,
                &format!("COPY copy:old copy:new {options}"),
                ZERO,
            );
            get(connection, b"copy:new", &bulk(b"present"));
            run(connection, "DEL copy:new", ONE);
        }
        run(connection, "COPY copy:none copy:new DB 0", ZERO);
        run(connection, "COPY copy:old copy:old DB 0", SAME);
    });
}

#[test]
fn copy_into_database_zero_with_replace() {
    on_connection(|connection| {
        set(connection, b"replace:old", b"new");
        for options in ["DB 0 REPLACE", "REPLACE DB 0", "replace db 0 replace"] {
            set(connection, b"replace:new", b"present");
            let line = format!("COPY replace:old replace:new {options}");
            run(connection, &line, ONE);
            get(connection, b"replace:new", &bulk(b"new"));
        }
        run(
            connection,
            "COPY replace:old replace:old REPLACE DB 0",
            SAME,
        );
    });
}

#[test]
fn copy_into_other_databases() {
    on_connection(|connection| {
        set(connection, b"other:old", b"new");
        for (options, reply) in [
            ("DB 16", NO_DATABASE),
            ("DB -1", NO_DATABASE),
            ("DB 2147483647", NO_DATABASE),
            ("DB -2147483648", NO_DATABASE),
            ("DB 2147483648", NOT_32_BITS),
            ("DB -2147483649", NOT_32_BITS),
            ("DB 9223372036854775808", NOT_A_NUMBER),
            ("DB x", NOT_A_NUMBER),
            ("DB ", NOT_A_NUMBER),
            ("DB 00", NOT_A_NUMBER),
            ("DB +0", NOT_A_NUMBER),
            ("DB 1.0", NOT_A_NUMBER),
            ("DB REPLACE", NOT_A_NUMBER),
            ("DB", SYNTAX),
            ("REPLACE DB", SYNTAX),
            ("DB 0 x", SYNTAX),
            ("x DB 16", SYNTAX),
            ("DB 16 x", NO_DATABASE),
            ("DB 16 DB 0", NO_DATABASE),
            ("DB 0 DB 16", NO_DATABASE),
            ("REPLACE DB 16", NO_DATABASE),
        ] {
            run(
                connection,
                &format!("COPY other:old other:new {options}"),
                reply,
            );
        }
        run(connection, "COPY other:old other:old DB 16", NO_DATABASE);
        run(connection, "EXISTS other:new", ZERO);
    });
}

#[test]
fn copy_into_database_zero_inside_multi() {
    check(&[
        ("SET multi:old a", OK),
        ("MULTI", OK),
        ("COPY multi:old multi:new DB 0", b"+QUEUED\r\n"),
        ("COPY multi:old multi:new DB 16", b"+QUEUED\r\n"),
        ("EXEC", &[b"*2\r\n", ONE, NO_DATABASE].concat()),
        ("GET multi:new", b"$1\r\na\r\n"),
    ]);
}

#[test]
fn steps_too_large_for_a_float() {
    check(&[
        ("HSET step:hash number 1 word x", b":2\r\n"),
        ("HINCRBYFLOAT step:hash number 1e5000", NOT_A_FLOAT),
        ("HINCRBYFLOAT step:hash number -1e5000", NOT_A_FLOAT),
        ("HINCRBYFLOAT step:hash word 1e5000", NOT_A_FLOAT),
        ("HINCRBYFLOAT step:hash new 1e5000", NOT_A_FLOAT),
        ("HINCRBYFLOAT step:none new 1e5000", NOT_A_FLOAT),
        ("HINCRBYFLOAT step:hash number inf", NOT_FINITE),
        ("HINCRBYFLOAT step:hash number -inf", NOT_FINITE),
        ("HINCRBYFLOAT step:hash number Infinity", NOT_FINITE),
        ("HINCRBYFLOAT step:hash number 0e5000", b"$1\r\n1\r\n"),
        ("HINCRBYFLOAT step:hash number 1e-400", b"$1\r\n1\r\n"),
        ("HLEN step:hash", b":2\r\n"),
        ("EXISTS step:none", ZERO),
    ]);
}

#[test]
fn cursors_in_many_forms() {
    let taken = [
        "0",
        " 0",
        "   0",
        "\t0",
        "\n0",
        "\x0b0",
        "\x0c0",
        "\r0",
        " \t\r\n0",
        "-0",
        "-00",
        "+0",
        "00",
        " -0",
        " +0",
        " 00",
        "0\0",
        "0\0x",
        " -0\0 1",
        "00000000000000000000000000000000000000000000000000",
    ];
    check_cursors(&taken, true);
    let refused = [
        "",
        " ",
        "-",
        "+",
        " -",
        "0 ",
        "-0 ",
        "- 0",
        "+ 0",
        "+-0",
        "-+0",
        "--0",
        "-1",
        "-5",
        "0x0",
        "0a",
        "a",
        "1.0",
        "\0",
        "\x000",
        "\u{a0}0",
        "-9223372036854775808",
        "18446744073709551616",
        "-18446744073709551616",
        "99999999999999999999999999999999999999999999999999",
    ];
    check_cursors(&refused, false);
}

#[test]
fn stars_and_an_empty_name() {
    on_connection(|connection| {
        run(connection, "HSET stars:hash  1", ONE);
        run(connection, "SADD stars:set ", ONE);
        run(connection, "ZADD stars:scores 1 ", ONE);
        for (pattern, is_found) in [
            ("*", true),
            ("", true),
            ("**", false),
            ("***", false),
            ("**a", false),
            ("*?", false),
        ] {
            for (start, names) in [
                ("HSCAN stars:hash", &["", "1"][..]),
                ("SSCAN stars:set", &[""]),
                ("ZSCAN stars:scores", &["", "1"]),
            ] {
                let names = if is_found { names } else { &[] };
                run(
                    connection,
                    &format!("{start} 0 MATCH {pattern}"),
                    &found(names),
                );
            }
        }
    });
}

#[test]
fn stars_and_other_names() {
    on_connection(|connection| {
        run(connection, "SADD names:set  a ab b", b":4\r\n");
        for (pattern, names) in [
            ("*", &["", "a", "ab", "b"][..]),
            ("**", &["a", "ab", "b"]),
            ("a**", &["a", "ab"]),
            ("**b", &["ab", "b"]),
            ("a**b", &["ab"]),
            ("**b**", &["ab", "b"]),
        ] {
            connection.send(&request(&[
                b"SSCAN",
                b"names:set",
                b"0",
                b"MATCH",
                pattern.as_bytes(),
            ]));
            let start = format!("*2\r\n$1\r\n0\r\n*{}\r\n", names.len());
            expect_members(connection, start.as_bytes(), names);
        }
    });
}

#[test]
fn stars_and_an_empty_key() {
    on_connection(|connection| {
        set(connection, b"", b"value");
        for (pattern, is_found) in [("*", true), ("**", false), ("***", false)] {
            run(connection, &format!("KEYS {pattern}"), b"");
            assert!(finds_empty_name(connection) == is_found, "KEYS {pattern}");
            let scan = format!("SCAN 0 COUNT 10000 MATCH {pattern}");
            run(connection, &scan, b"*2\r\n$1\r\n0\r\n");
            assert!(finds_empty_name(connection) == is_found, "SCAN {pattern}");
        }
        run(connection, "DEL ", ONE);
    });
}
