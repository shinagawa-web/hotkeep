use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, on_connection, request, set};

const MEGABYTE: usize = 1_000_000;
const STORED: usize = 10 * MEGABYTE;
const LEFT: usize = 2 * MEGABYTE;
const LIMIT: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(10);

fn information(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').unwrap().parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length)).unwrap();
    connection.expect_reply(b"\r\n");
    text
}

fn used_memory(connection: &mut Connection, line: &str) -> usize {
    let text = information(connection, line);
    let mut section = "";
    let mut found = Vec::new();
    for line in text.lines() {
        if line.starts_with("# ") {
            section = line;
        } else if let Some(number) = line.strip_prefix("used_memory:") {
            found.push((section, number));
        }
    }
    let [("# Memory", number)] = found[..] else {
        panic!("used_memory is not once in the section Memory: {text:?}");
    };
    number.parse().unwrap()
}

fn check_growth(connection: &mut Connection, before: usize, name: &str, count: usize) {
    let value = vec![b'x'; STORED / count];
    let keys: Vec<_> = (0..count)
        .map(|number| format!("{name}-{number}"))
        .collect();
    for key in &keys {
        set(connection, key.as_bytes(), &value);
    }
    let full = used_memory(connection, "INFO memory");
    assert!(
        full + LEFT >= before + STORED,
        "{before} grew only to {full}"
    );
    for key in &keys {
        connection.send(&request(&[b"DEL", key.as_bytes()]));
        connection.expect_reply(b":1\r\n");
    }
    let deadline = Instant::now() + LIMIT;
    loop {
        let after = used_memory(connection, "INFO memory");
        if after <= before + LEFT {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{before} grew to {full} and fell only to {after}"
        );
        sleep(PAUSE);
    }
}

#[test]
fn info_has_the_used_memory() {
    on_connection(|connection| {
        for line in [
            "INFO",
            "info",
            "INFO memory",
            "INFO MEMORY",
            "INFO memory persistence",
            "INFO persistence memory",
            "INFO server memory clients",
        ] {
            assert!(used_memory(connection, line) > 0, "{line}");
        }
    });
}

#[test]
fn it_grows_with_the_values_and_falls_after_they_are_deleted() {
    on_connection(|connection| {
        let before = used_memory(connection, "INFO memory");
        check_growth(connection, before, "large", 10);
        check_growth(connection, before, "small", 2000);
    });
}
