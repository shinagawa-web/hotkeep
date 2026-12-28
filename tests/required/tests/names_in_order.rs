use support::{Connection, array, bulk, check, exchange, on_connection, request, run};

const EMPTY: &[u8] = b"*0\r\n";
const NAMES: [&[u8]; 20] = [
    b"",
    b"\0",
    b"\0\0",
    b"\r\n",
    b" ",
    b"(",
    b"(a",
    b"+",
    b"-",
    b"10",
    b"9",
    b"A",
    b"[",
    b"a",
    b"a\0",
    b"aa",
    b"b",
    b"\x7f",
    b"\x80",
    b"\xff\xff",
];
const LIMITS: [&[u8]; 24] = [
    b"-",
    b"+",
    b"[",
    b"(",
    b"[\0",
    b"(\0",
    b"(\0\0\0",
    b"[(",
    b"([",
    b"[[",
    b"((",
    b"[+",
    b"[-",
    b"(-",
    b"[a",
    b"(a",
    b"[a\0",
    b"(aa",
    b"[ab",
    b"(b",
    b"[\x80",
    b"(\xff",
    b"[\xff\xff",
    b"(\xff\xff\xff",
];

type Names = Vec<Vec<u8>>;

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn add(connection: &mut Connection, key: &str, score: &str, names: &[Vec<u8>]) {
    let mut arguments = vec![b"ZADD", key.as_bytes()];
    for name in names.iter().rev() {
        arguments.extend([score.as_bytes(), name]);
    }
    exchange(connection, &request(&arguments), &number(names.len()));
}

fn small_and_large() -> [(&'static str, Names); 2] {
    let small: Names = NAMES.iter().map(|name| name.to_vec()).collect();
    let mut large = small.clone();
    large.extend((0..180).map(|number| format!("a{number:03}").into_bytes()));
    large.sort();
    [("small", small), ("large", large)]
}

fn is_inside(name: &[u8], least: &[u8], most: &[u8]) -> bool {
    let after = match least[0] {
        b'-' => true,
        b'[' => name >= &least[1..],
        b'(' => name > &least[1..],
        _ => false,
    };
    let before = match most[0] {
        b'+' => true,
        b'[' => name <= &most[1..],
        b'(' => name < &most[1..],
        _ => false,
    };
    after && before
}

fn numbered(count: usize) -> Names {
    (0..count)
        .map(|number| format!("name:{number:05}").into_bytes())
        .collect()
}

#[test]
fn ranges_and_counts() {
    on_connection(|connection| {
        for (size, names) in small_and_large() {
            let key = format!("names-range-{size}");
            add(connection, &key, "0", &names);
            let key = key.as_bytes();
            for least in LIMITS {
                for most in LIMITS {
                    let mut found: Vec<_> = names
                        .iter()
                        .filter(|name| is_inside(name, least, most))
                        .collect();
                    let up = array(&found);
                    found.reverse();
                    let down = array(&found);
                    let requests = [
                        request(&[b"ZRANGEBYLEX", key, least, most]),
                        request(&[b"ZRANGE", key, least, most, b"BYLEX"]),
                        request(&[b"ZREVRANGEBYLEX", key, most, least]),
                        request(&[b"ZRANGE", key, most, least, b"BYLEX", b"REV"]),
                        request(&[b"ZLEXCOUNT", key, least, most]),
                    ];
                    let replies = [&up, &up, &down, &down, &number(found.len())[..]];
                    exchange(connection, &requests.concat(), &replies.concat());
                }
            }
        }
    });
}

#[test]
fn removed_ranges() {
    on_connection(|connection| {
        for (size, names) in small_and_large() {
            let key = format!("names-remove-{size}");
            add(connection, &key, "0", &names);
            for least in LIMITS {
                for most in LIMITS {
                    let (removed, left): (Names, Names) = names
                        .iter()
                        .cloned()
                        .partition(|name| is_inside(name, least, most));
                    let line = request(&[b"ZREMRANGEBYLEX", key.as_bytes(), least, most]);
                    exchange(connection, &line, &number(removed.len()));
                    run(connection, &format!("ZRANGE {key} 0 -1"), &array(&left));
                    run(connection, &format!("ZCARD {key}"), &number(left.len()));
                    if !removed.is_empty() {
                        add(connection, &key, "0", &removed);
                    }
                }
            }
        }
    });
}

#[test]
fn any_equal_score() {
    on_connection(|connection| {
        for (size, names) in small_and_large() {
            for score in ["-inf", "-2.5", "1000", "inf"] {
                let key = format!("names-score-{size}-{score}");
                add(connection, &key, score, &names);
                let found: Vec<_> = names
                    .iter()
                    .filter(|name| is_inside(name, b"(a", b"[b"))
                    .collect();
                let line = format!("ZRANGEBYLEX {key} (a [b");
                run(connection, &line, &array(&found));
                let line = format!("ZLEXCOUNT {key} (a [b");
                run(connection, &line, &number(found.len()));
                let line = format!("ZREMRANGEBYLEX {key} (a [b");
                run(connection, &line, &number(found.len()));
                run(connection, &line, b":0\r\n");
                let line = format!("ZSCORE {key} a");
                run(connection, &line, &bulk(score.as_bytes()));
            }
        }
    });
}

#[test]
fn limits() {
    on_connection(|connection| {
        for size in [10, 60, 600] {
            let key = format!("names-limit-{size}");
            let names = numbered(size);
            add(connection, &key, "0", &names);
            let reversed: Names = names.iter().rev().cloned().collect();
            for (limit, start, end) in [
                ("0 0", 0, 0),
                ("0 1", 0, 1),
                ("3 4", 3, 7),
                ("2 -1", 2, size),
                ("2 -9", 2, size),
                ("-1 2", 0, 0),
                ("-1 -1", 0, 0),
                ("9 1000", 9, size),
                ("600 1", 0, 0),
                ("1 9223372036854775807", 1, size),
                ("9223372036854775807 9223372036854775807", 0, 0),
                ("-9223372036854775808 1", 0, 0),
                ("0 1 LIMIT 1 2", 1, 3),
            ] {
                let line = format!("ZRANGEBYLEX {key} - + LIMIT {limit}");
                run(connection, &line, &array(&names[start..end]));
                let line = format!("zrevrangebylex {key} + - limit {limit}");
                run(connection, &line, &array(&reversed[start..end]));
            }
            let line = format!("ZRANGEBYLEX {key} (name:00001 [name:00006 LIMIT 1 3");
            run(connection, &line, &array(&names[3..6]));
            let line = format!("ZREVRANGEBYLEX {key} (name:00006 - LIMIT 1 3");
            run(
                connection,
                &line,
                &words("name:00004 name:00003 name:00002"),
            );
        }
    });
}

#[test]
fn missing_key() {
    check(&[
        ("ZRANGEBYLEX names-missing - +", EMPTY),
        ("ZRANGEBYLEX names-missing [a (b LIMIT 0 5", EMPTY),
        ("ZREVRANGEBYLEX names-missing + -", EMPTY),
        ("ZLEXCOUNT names-missing - +", b":0\r\n"),
        ("ZREMRANGEBYLEX names-missing - +", b":0\r\n"),
        ("EXISTS names-missing", b":0\r\n"),
    ]);
}

#[test]
fn the_last_name_removed_removes_the_key() {
    on_connection(|connection| {
        for (size, names) in small_and_large() {
            let key = format!("names-last-{size}");
            add(connection, &key, "0", &names);
            run(connection, &format!("EXPIRE {key} 5000"), b":1\r\n");
            let line = format!("ZREMRANGEBYLEX {key} - +");
            run(connection, &line, &number(names.len()));
            run(connection, &format!("EXISTS {key}"), b":0\r\n");
            run(connection, &line, b":0\r\n");
            run(connection, &format!("SADD {key} a"), b":1\r\n");
        }
    });
}

#[test]
fn only_an_empty_name() {
    check(&[
        ("ZADD names-empty 0 ", b":1\r\n"),
        ("ZRANGEBYLEX names-empty - +", &array(&[""])),
        ("ZRANGEBYLEX names-empty [ [", &array(&[""])),
        ("ZRANGEBYLEX names-empty ( +", EMPTY),
        ("ZREVRANGEBYLEX names-empty [ -", &array(&[""])),
        ("ZLEXCOUNT names-empty - (", b":0\r\n"),
        ("ZREMRANGEBYLEX names-empty ( +", b":0\r\n"),
        ("ZREMRANGEBYLEX names-empty - [", b":1\r\n"),
        ("EXISTS names-empty", b":0\r\n"),
    ]);
}

#[test]
fn a_small_range_of_some_thousand_names() {
    on_connection(|connection| {
        let key = "names-thousands";
        let mut names = numbered(5000);
        add(connection, key, "0", &names);
        run(connection, &format!("ZLEXCOUNT {key} - +"), b":5000\r\n");
        for start in (0..5000).step_by(499) {
            let end = (start + 3).min(5000);
            let least = format!("[name:{start:05}");
            let most = format!("(name:{end:05}");
            let mut found = names[start..end].to_vec();
            let line = format!("ZRANGEBYLEX {key} {least} {most}");
            run(connection, &line, &array(&found));
            let line = format!("ZLEXCOUNT {key} {least} {most}");
            run(connection, &line, &number(found.len()));
            found.reverse();
            let line = format!("ZREVRANGEBYLEX {key} {most} {least}");
            run(connection, &line, &array(&found));
        }
        for start in (0..5000).step_by(499).rev() {
            let end = (start + 3).min(5000);
            let line = format!("ZREMRANGEBYLEX {key} [name:{start:05} (name:{end:05}");
            run(connection, &line, &number(end - start));
            names.drain(start..end);
        }
        run(connection, &format!("ZRANGE {key} 0 -1"), &array(&names));
        let line = format!("ZLEXCOUNT {key} - +");
        run(connection, &line, &number(names.len()));
    });
}
