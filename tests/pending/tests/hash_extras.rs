use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_seconds_left, hgetall,
    on_connection, request, run,
};

const EMPTY: &[u8] = b"*0\r\n";
const NULL: &[u8] = b"_\r\n";
const NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NOT_FINITE: &[u8] = b"-ERR value is NaN or Infinity\r\n";
const VALUE_IS_NO_FLOAT: &[u8] = b"-ERR hash value is not a float\r\n";
const RESULT_NOT_FINITE: &[u8] = b"-ERR increment would produce NaN or Infinity\r\n";
const LARGEST: &str = "9223372036854775807";
const LARGEST_WITH_VALUES: &str = "4611686018427387903";
const TIMES: usize = 40;

type Fields = Vec<(String, String)>;

fn fields(count: usize, size: usize) -> Fields {
    (0..count)
        .map(|number| (format!("f{number:03}"), format!("{number:0size$}")))
        .collect()
}

fn hashes(name: &str) -> Vec<(String, Fields)> {
    [(1, 3), (5, 3), (128, 3), (129, 3), (5, 200), (300, 3)]
        .map(|(count, size)| (format!("{name}-{count}-{size}"), fields(count, size)))
        .into()
}

fn hset(connection: &mut Connection, key: &str, fields: &Fields) {
    let mut words: Vec<&[u8]> = vec![b"HSET", key.as_bytes()];
    words.extend(
        fields
            .iter()
            .flat_map(|(a, b)| [a.as_bytes(), b.as_bytes()]),
    );
    let reply = format!(":{}\r\n", fields.len());
    exchange(connection, &request(&words), reply.as_bytes());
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

fn names(fields: &Fields) -> Vec<Vec<u8>> {
    fields
        .iter()
        .map(|(field, _)| bulk(field.as_bytes()))
        .collect()
}

fn pairs(fields: &Fields, start: &[u8]) -> Vec<Vec<u8>> {
    fields
        .iter()
        .map(|(field, value)| [start, &bulk(field.as_bytes()), &bulk(value.as_bytes())].concat())
        .collect()
}

fn receive_items(connection: &mut Connection, items: &[Vec<u8>], count: usize) -> Vec<usize> {
    let length = items[0].len();
    let reply = connection.receive_exactly(length * count);
    let numbers = reply.chunks(length).map(|item| {
        let number = items.iter().position(|expected| expected == item);
        number.unwrap_or_else(|| panic!("unexpected item \"{}\"", item.escape_ascii()))
    });
    numbers.collect()
}

fn count_different(mut numbers: Vec<usize>) -> usize {
    numbers.sort();
    numbers.dedup();
    numbers.len()
}

fn check_counts(connection: &mut Connection, line: &str, items: &[Vec<u8>], parts: usize) {
    let total = items.len();
    let largest = if line.ends_with("WITHVALUES") {
        LARGEST_WITH_VALUES
    } else {
        LARGEST
    };
    let mut ask = |count: &str, received: usize| {
        let line = line.replace("COUNT", count);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        connection.expect_reply(format!("*{}\r\n", received * parts).as_bytes());
        receive_items(connection, items, received)
    };
    for count in [
        1,
        2,
        total / 4,
        total / 2,
        total - 1,
        total,
        total + 1,
        5 * total,
    ] {
        let numbers = ask(&count.to_string(), count.min(total));
        assert_eq!(count_different(numbers), count.min(total), "{line} {count}");
    }
    assert_eq!(count_different(ask(largest, total)), total);
    for count in [1, 2, total + 1] {
        ask(&format!("-{count}"), count);
    }
    let many = TIMES * total;
    assert_eq!(count_different(ask(&format!("-{many}"), many)), total);
    let half = total.div_ceil(2);
    let numbers = (0..2 * TIMES).flat_map(|_| ask(&half.to_string(), half));
    assert_eq!(count_different(numbers.collect()), total);
}

#[test]
fn hstrlen() {
    on_connection(|connection| {
        for (key, fields) in hashes("strlen") {
            hset(connection, &key, &fields);
            let reply = format!(":{}\r\n", fields[0].1.len());
            for (field, _) in &fields {
                run(
                    connection,
                    &format!("HSTRLEN {key} {field}"),
                    reply.as_bytes(),
                );
            }
            run(connection, &format!("HSTRLEN {key} missing"), b":0\r\n");
            hgetall(connection, key.as_bytes(), &fields);
        }
        run(connection, "HSTRLEN strlen-missing a", b":0\r\n");
        run(connection, "EXISTS strlen-missing", b":0\r\n");
    });
}

#[test]
fn hstrlen_of_values_of_many_sizes() {
    on_connection(|connection| {
        for size in [0, 1, 9, 10, 127, 128, 129, 1536, 70_000] {
            let value = vec![b'\0'; size];
            let set = request(&[b"HSET", b"strlen-sizes", b"\r\n", &value]);
            connection.send(&set);
            connection.receive_exactly(4);
            let ask = request(&[b"HSTRLEN", b"strlen-sizes", b"\r\n"]);
            exchange(connection, &ask, format!(":{size}\r\n").as_bytes());
        }
    });
}

#[test]
fn hstrlen_counts_the_bytes_of_changed_values() {
    check(&[
        ("HSET strlen-changed a 99 b é c -5", b":3\r\n"),
        ("HSTRLEN strlen-changed a", b":2\r\n"),
        ("HSTRLEN strlen-changed b", b":2\r\n"),
        ("hstrlen strlen-changed c", b":2\r\n"),
        ("HINCRBY strlen-changed a 1", b":100\r\n"),
        ("HSTRLEN strlen-changed a", b":3\r\n"),
        ("HINCRBYFLOAT strlen-changed a 0.25", b"$6\r\n100.25\r\n"),
        ("HSTRLEN strlen-changed a", b":6\r\n"),
        ("HDEL strlen-changed a", b":1\r\n"),
        ("HSTRLEN strlen-changed a", b":0\r\n"),
    ]);
}

#[test]
fn hincrbyfloat() {
    on_connection(|connection| {
        for (number, (start, step, result)) in [
            ("", "10.5", "10.5"),
            ("", "3", "3"),
            ("", "-0.25", "-0.25"),
            ("", "0", "0"),
            ("", "-0", "0"),
            ("", "3.0", "3"),
            ("", "1e20", "100000000000000000000"),
            ("", "+1.5", "1.5"),
            ("", ".5", "0.5"),
            ("", "5.", "5"),
            ("", "01", "1"),
            ("10.5", "0.1", "10.6"),
            ("10.5", "-10.5", "0"),
            ("10", "1.5", "11.5"),
            ("5", "-7", "-2"),
            ("3.0e3", "200", "3200"),
            ("3", "5.0e3", "5003"),
            ("0.5", "25E-2", "0.75"),
            ("+2", "1", "3"),
            ("007", "1", "8"),
            ("1.50", "0", "1.5"),
            ("0.000030517578125", "0", "0.000030517578125"),
            ("9007199254740991", "1", "9007199254740992"),
            ("-1e15", "0.5", "-999999999999999.5"),
        ]
        .into_iter()
        .enumerate()
        {
            for (key, mut fields) in hashes(&format!("float-{number}")) {
                hset(connection, &key, &fields);
                if !start.is_empty() {
                    run(connection, &format!("HSET {key} a {start}"), b":1\r\n");
                }
                let line = format!("HINCRBYFLOAT {key} a {step}");
                run(connection, &line, &bulk(result.as_bytes()));
                fields.push(("a".into(), result.into()));
                hgetall(connection, key.as_bytes(), &fields);
            }
        }
    });
}

#[test]
fn hincrbyfloat_on_a_missing_key() {
    check(&[
        ("HINCRBYFLOAT float-new a 1.5", b"$3\r\n1.5\r\n"),
        ("hincrbyfloat float-new a 1.5", b"$1\r\n3\r\n"),
        ("HINCRBY float-new a 1", b":4\r\n"),
        ("HINCRBYFLOAT float-new b -1", b"$2\r\n-1\r\n"),
        ("HLEN float-new", b":2\r\n"),
        ("TTL float-new", b":-1\r\n"),
    ]);
}

#[test]
fn hincrbyfloat_on_wrong_values() {
    on_connection(|connection| {
        for (key, mut fields) in hashes("float-wrong") {
            hset(connection, &key, &fields);
            for (field, value) in [("a", "abc"), ("b", "1x"), ("c", "nan"), ("d", "inf")] {
                run(
                    connection,
                    &format!("HSET {key} {field} {value}"),
                    b":1\r\n",
                );
                fields.push((field.into(), value.into()));
            }
            let set = request(&[b"HSET", key.as_bytes(), b"e", b"", b"f", b" 1"]);
            exchange(connection, &set, b":2\r\n");
            fields.push(("e".into(), "".into()));
            fields.push(("f".into(), " 1".into()));
            for (field, reply) in [
                ("a", VALUE_IS_NO_FLOAT),
                ("b", VALUE_IS_NO_FLOAT),
                ("c", VALUE_IS_NO_FLOAT),
                ("d", RESULT_NOT_FINITE),
                ("e", VALUE_IS_NO_FLOAT),
                ("f", VALUE_IS_NO_FLOAT),
            ] {
                run(connection, &format!("HINCRBYFLOAT {key} {field} 1"), reply);
                run(
                    connection,
                    &format!("HINCRBYFLOAT {key} {field} x"),
                    NO_FLOAT,
                );
            }
            hgetall(connection, key.as_bytes(), &fields);
        }
    });
}

#[test]
fn hincrbyfloat_by_wrong_numbers() {
    on_connection(|connection| {
        run(connection, "HSET float-steps a 1.5", b":1\r\n");
        for (step, reply) in [
            ("x", NO_FLOAT),
            ("", NO_FLOAT),
            ("1x", NO_FLOAT),
            ("1,5", NO_FLOAT),
            (" 1", NO_FLOAT),
            ("1 ", NO_FLOAT),
            ("nan", NO_FLOAT),
            ("inf", NOT_FINITE),
            ("-inf", NOT_FINITE),
            ("infinity", NOT_FINITE),
        ] {
            for key in ["float-steps", "float-steps-missing"] {
                let words = [b"HINCRBYFLOAT", key.as_bytes(), b"a", step.as_bytes()];
                exchange(connection, &request(&words), reply);
            }
        }
        run(connection, "HGET float-steps a", b"$3\r\n1.5\r\n");
        run(connection, "EXISTS float-steps-missing", b":0\r\n");
    });
}

#[test]
fn hincrbyfloat_makes_a_small_hash_large() {
    on_connection(|connection| {
        let mut expected = Fields::new();
        for (field, _) in fields(200, 3) {
            for result in ["0.5", "1"] {
                let line = format!("HINCRBYFLOAT float-grows {field} 0.5");
                run(connection, &line, &bulk(result.as_bytes()));
            }
            expected.push((field, "1".into()));
            hgetall(connection, b"float-grows", &expected);
        }
        for number in 0..100 {
            let line = format!("HINCRBYFLOAT float-bytes {number} 1e20");
            run(connection, &line, &bulk(b"100000000000000000000"));
        }
        let expected: Fields = (0..100)
            .map(|number| (number.to_string(), "100000000000000000000".into()))
            .collect();
        hgetall(connection, b"float-bytes", &expected);
    });
}

#[test]
fn hincrbyfloat_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "HSET float-expiry a 1", b":1\r\n");
        run(connection, "EXPIRE float-expiry 5000", b":1\r\n");
        run(
            connection,
            "HINCRBYFLOAT float-expiry a 1.5",
            b"$3\r\n2.5\r\n",
        );
        run(
            connection,
            "HINCRBYFLOAT float-expiry b 1.5",
            b"$3\r\n1.5\r\n",
        );
        expect_seconds_left(connection, "float-expiry", 5000);
    });
}

#[test]
fn hrandfield_without_a_count() {
    on_connection(|connection| {
        for (key, fields) in hashes("random") {
            hset(connection, &key, &fields);
            let count = TIMES * fields.len();
            for chunk in [1, count] {
                let ask = request(&[b"HRANDFIELD", key.as_bytes()]);
                connection.send(&ask.repeat(chunk));
                let numbers = receive_items(connection, &names(&fields), chunk);
                assert!(chunk == 1 || count_different(numbers) == fields.len());
            }
            hgetall(connection, key.as_bytes(), &fields);
        }
    });
}

#[test]
fn hrandfield_with_a_count() {
    for version in [2, 3] {
        on_connection(|connection| {
            if version == 3 {
                hello_3(connection);
            }
            for (key, fields) in hashes(&format!("random-count-{version}")) {
                hset(connection, &key, &fields);
                let line = format!("HRANDFIELD {key} COUNT");
                check_counts(connection, &line, &names(&fields), 1);
                let line = format!("{line} WITHVALUES");
                if version == 2 {
                    check_counts(connection, &line, &pairs(&fields, b""), 2);
                } else {
                    check_counts(connection, &line, &pairs(&fields, b"*2\r\n"), 1);
                }
                run(
                    connection,
                    &format!("HLEN {key}"),
                    format!(":{}\r\n", fields.len()).as_bytes(),
                );
            }
        });
    }
}

#[test]
fn hrandfield_with_a_count_of_0_and_on_a_missing_key() {
    check(&[("HSET random-zero a 1", b":1\r\n")]);
    for version in [2, 3] {
        on_connection(|connection| {
            if version == 3 {
                hello_3(connection);
            }
            for line in [
                "HRANDFIELD random-zero 0",
                "HRANDFIELD random-zero 0 WITHVALUES",
                "HRANDFIELD random-missing 0",
                "HRANDFIELD random-missing 5",
                "HRANDFIELD random-missing -5",
                "HRANDFIELD random-missing 5 WITHVALUES",
                "HRANDFIELD random-missing -5 WITHVALUES",
            ] {
                run(connection, line, EMPTY);
            }
            let missing = if version == 3 { NULL } else { MISSING };
            run(connection, "HRANDFIELD random-missing", missing);
            run(connection, "EXISTS random-missing", b":0\r\n");
        });
    }
}

#[test]
fn hrandfield_after_changes() {
    check(&[
        ("HSET random-changed a 1 b 2", b":2\r\n"),
        ("HDEL random-changed a", b":1\r\n"),
        ("HRANDFIELD random-changed", b"$1\r\nb\r\n"),
        (
            "hrandfield random-changed 3 withvalues",
            &array(&["b", "2"]),
        ),
        ("HINCRBYFLOAT random-changed b 0.5", b"$3\r\n2.5\r\n"),
        (
            "HRANDFIELD random-changed -2 WithValues",
            &array(&["b", "2.5", "b", "2.5"]),
        ),
        ("DEL random-changed", b":1\r\n"),
        ("HRANDFIELD random-changed 1", EMPTY),
    ]);
    on_connection(|connection| {
        let fields = fields(300, 3);
        hset(connection, "random-fewer", &fields);
        for (field, _) in &fields[1..] {
            run(connection, &format!("HDEL random-fewer {field}"), b":1\r\n");
        }
        let left = array(&["f000", "000"]);
        run(connection, "HRANDFIELD random-fewer", b"$4\r\nf000\r\n");
        run(connection, "HRANDFIELD random-fewer 9 WITHVALUES", &left);
        run(connection, "SET random-fewer value", OK);
    });
}
