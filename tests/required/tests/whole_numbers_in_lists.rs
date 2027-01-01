use support::{
    Connection, OwnServer, array, expect_list, on_connection, request, run, start_server,
};

const BORDERS: [i64; 21] = [
    0,
    -1,
    127,
    128,
    -128,
    -129,
    32_767,
    32_768,
    -32_768,
    -32_769,
    8_388_608,
    999_999_999,
    2_147_483_647,
    2_147_483_648,
    -2_147_483_648,
    -2_147_483_649,
    1_099_511_627_776,
    281_474_976_710_656,
    36_028_797_018_963_968,
    i64::MAX,
    i64::MIN,
];
const TEXTS: [&str; 9] = [
    "007",
    "+1",
    "-0",
    "1e3",
    " 1",
    "1 ",
    "-",
    "",
    "9223372036854775808",
];
const SIZES: [usize; 5] = [5, 100, 128, 129, 400];

fn numbers(count: usize) -> Vec<String> {
    let numbers = 0..count;
    numbers
        .map(|number| (100_000 + number).to_string())
        .collect()
}

fn send(connection: &mut Connection, words: &[&str], reply: &str) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    connection.expect_reply(reply.as_bytes());
}

fn fill(connection: &mut Connection, key: &str, values: &[String]) {
    let mut words = vec!["RPUSH", key];
    words.extend(values.iter().map(String::as_str));
    send(connection, &words, &format!(":{}\r\n", values.len()));
}

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = String::from_utf8(length).unwrap();
    let length = length.trim_start_matches('$').trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let used = lines.find_map(|line| line.strip_prefix("used_memory:"));
    used.unwrap().parse().unwrap()
}

#[test]
fn numbers_take_less_memory_than_their_digits() {
    let server = start_server();
    let mut connection = server.connect("memory: ");
    let before = used_memory(&mut connection);
    let values = numbers(100);
    for list in 0..2000 {
        fill(&mut connection, &format!("list{list}"), &values);
    }
    let each = (used_memory(&mut connection) - before) / 2000;
    assert!(each < 650, "a list of 100 numbers takes {each} bytes");
}

#[test]
fn numbers_at_the_borders_of_each_width() {
    on_connection(|connection| {
        for (at, border) in BORDERS.iter().enumerate() {
            let key = format!("border{at}");
            let mut values = numbers(3);
            fill(connection, &key, &values);
            values.insert(1, border.to_string());
            let line = format!("LINSERT {key} AFTER 100000 {border}");
            run(connection, &line, b":4\r\n");
            expect_list(connection, key.as_bytes(), &values);
            run(connection, &format!("LPOS {key} {border}"), b":1\r\n");
            let reply = format!("${}\r\n{border}\r\n", border.to_string().len());
            run(connection, &format!("LINDEX {key} 1"), reply.as_bytes());
            let alone = format!("alone{at}");
            run(connection, &format!("LPUSH {alone} {border}"), b":1\r\n");
            run(connection, &format!("LPOS {alone} {border}"), b":0\r\n");
            run(connection, &format!("LPOP {alone}"), reply.as_bytes());
        }
    });
}

#[test]
fn texts_that_look_like_numbers_stay() {
    on_connection(|connection| {
        for (at, text) in TEXTS.iter().enumerate() {
            for size in SIZES {
                let key = format!("text{at}-{size}");
                let mut values = numbers(size);
                fill(connection, &key, &values);
                let reply = format!(":{}\r\n", size + 1);
                send(
                    connection,
                    &["LINSERT", &key, "BEFORE", "100002", text],
                    &reply,
                );
                values.insert(2, text.to_string());
                expect_list(connection, key.as_bytes(), &values);
                send(connection, &["LPOS", &key, text], ":2\r\n");
                send(connection, &["LSET", &key, "4", text], "+OK\r\n");
                values[4] = text.to_string();
                send(
                    connection,
                    &["RPUSH", &key, text],
                    &format!(":{}\r\n", size + 2),
                );
                values.push(text.to_string());
                send(
                    connection,
                    &["LPUSH", &key, text],
                    &format!(":{}\r\n", size + 3),
                );
                values.insert(0, text.to_string());
                expect_list(connection, key.as_bytes(), &values);
                send(connection, &["LREM", &key, "0", text], ":4\r\n");
                values.retain(|value| value != text);
                expect_list(connection, key.as_bytes(), &values);
            }
        }
    });
}

#[test]
fn numbers_change_at_every_place() {
    on_connection(|connection| {
        for size in SIZES {
            let key = format!("change{size}");
            let mut values = numbers(size);
            fill(connection, &key, &values);
            for at in [0, size / 2, size - 1] {
                run(connection, &format!("LSET {key} {at} 7"), b"+OK\r\n");
                values[at] = "7".to_string();
            }
            run(
                connection,
                &format!("LPOS {key} 7 RANK -1"),
                format!(":{}\r\n", size - 1).as_bytes(),
            );
            for missing in ["word", "16877217"] {
                run(connection, &format!("LPOS {key} {missing}"), b"$-1\r\n");
            }
            run(connection, &format!("LREM {key} -2 7"), b":2\r\n");
            values.remove(size - 1);
            values.remove(size / 2);
            expect_list(connection, key.as_bytes(), &values);
            for value in ["8", "9"] {
                run(
                    connection,
                    &format!("LPUSH {key} {value}"),
                    format!(":{}\r\n", values.len() + 1).as_bytes(),
                );
                values.insert(0, value.to_string());
            }
            run(
                connection,
                &format!("RPOP {key} 2"),
                &array(&[&values[values.len() - 1], &values[values.len() - 2]]),
            );
            values.truncate(values.len() - 2);
            run(connection, &format!("LTRIM {key} 1 -1"), b"+OK\r\n");
            values.remove(0);
            expect_list(connection, key.as_bytes(), &values);
            let last = &values[values.len() - 1];
            run(
                connection,
                &format!("RPOP {key}"),
                format!("${}\r\n{last}\r\n", last.len()).as_bytes(),
            );
        }
    });
}

#[test]
fn full_blocks_split_and_join() {
    on_connection(|connection| {
        let mut values = numbers(400);
        fill(connection, "blocks", &values);
        run(connection, "LINSERT blocks BEFORE 100390 4", b":401\r\n");
        values.insert(390, "4".to_string());
        for (step, value) in ["5", "word", "6"].into_iter().enumerate() {
            for at in [60, 200, 330] {
                let next = values[at].clone();
                let line = format!("LINSERT blocks BEFORE {next} {value}");
                let found = values.iter().position(|value| *value == next).unwrap();
                values.insert(found, value.to_string());
                run(
                    connection,
                    &line,
                    format!(":{}\r\n", values.len()).as_bytes(),
                );
                expect_list(connection, b"blocks", &values);
            }
            let line = format!("LREM blocks 0 {value}");
            if step > 0 {
                run(connection, &line, b":3\r\n");
                values.retain(|one| one != value);
            }
            expect_list(connection, b"blocks", &values);
        }
        run(connection, "LTRIM blocks 100 300", b"+OK\r\n");
        expect_list(connection, b"blocks", &values[100..301]);
    });
}

#[test]
fn a_long_number_among_short_ones() {
    on_connection(|connection| {
        let mut values = vec!["1".to_string(); 100];
        fill(connection, "short", &values);
        run(connection, "RPUSH short -9223372036854775808", b":101\r\n");
        values.push(i64::MIN.to_string());
        expect_list(connection, b"short", &values);
    });
}

#[test]
fn encodings_sorting_and_copies() {
    on_connection(|connection| {
        fill(connection, "few", &numbers(100));
        run(connection, "OBJECT ENCODING few", b"$8\r\nlistpack\r\n");
        fill(connection, "many", &numbers(3000));
        run(connection, "OBJECT ENCODING many", b"$9\r\nquicklist\r\n");
        run(connection, "RPUSH mixed 30 word 4", b":3\r\n");
        run(connection, "SORT mixed ALPHA", &array(&["30", "4", "word"]));
        run(connection, "RPUSH plain 30 -5 4", b":3\r\n");
        run(connection, "SORT plain", &array(&["-5", "4", "30"]));
        run(connection, "COPY many copy", b":1\r\n");
        run(connection, "RPOP many", b"$6\r\n102999\r\n");
        run(connection, "LPOP many", b"$6\r\n100000\r\n");
        expect_list(connection, b"copy", &numbers(3000));
        run(connection, "LMOVE plain other LEFT RIGHT", b"$2\r\n30\r\n");
        run(connection, "BLPOP plain 0", &array(&["plain", "-5"]));
    });
}

fn expect_saved(server: &OwnServer, lists: &[(&str, Vec<String>)]) {
    let mut connection = server.connect("saved: ");
    for (key, values) in lists {
        expect_list(&mut connection, key.as_bytes(), values);
    }
}

#[test]
fn a_saved_file_holds_the_same_lists() {
    let server = start_server();
    let mut mixed = numbers(300);
    mixed.insert(200, "word".to_string());
    let lists = [
        ("few", numbers(20)),
        ("many", numbers(300)),
        ("mixed", mixed),
    ];
    let mut connection = server.connect("before: ");
    for (key, values) in &lists {
        fill(&mut connection, key, values);
    }
    run(&mut connection, "SAVE", b"+OK\r\n");
    server.start_again();
    expect_saved(&server, &lists);
}
