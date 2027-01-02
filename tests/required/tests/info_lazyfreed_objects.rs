use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const PONG: &[u8] = b"+PONG\r\n";

type Fill = fn(&mut Connection, usize);

const KINDS: [(&str, Fill, usize, usize); 7] = [
    ("set", fill_set, 64, 200),
    ("hash", fill_hash, 200, 600),
    ("sorted set", fill_sorted_set, 64, 200),
    ("list", fill_list, 10, 200),
    ("stream", fill_stream, 100, 10_000),
    ("pending", fill_pending, 10, 100),
    ("paths", fill_paths, 10, 100),
];
const REMOVALS: [(&str, u64); 12] = [
    ("DEL large", 1),
    ("UNLINK large small", 1),
    ("SET large 1", 1),
    ("PEXPIRE large 0", 1),
    ("RENAME small large", 1),
    ("COPY small large REPLACE", 1),
    ("SINTERSTORE large small small", 1),
    ("SINTERSTORE large small none", 1),
    ("PEXPIRE large 5", 1),
    ("RENAME large other", 0),
    ("MOVE large 1", 0),
    ("SREM large m1 m2", 0),
];
const FLUSHES: [(&str, u64); 6] = [
    ("FLUSHALL", 4),
    ("FLUSHALL ASYNC", 4),
    ("FLUSHALL SYNC", 0),
    ("FLUSHDB", 3),
    ("FLUSHDB async", 3),
    ("FLUSHDB sync", 0),
];

fn answer(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&[request(words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    let reply: String = String::from_utf8_lossy(&reply).into();
    assert!(!reply.starts_with('-'), "{reply}");
    reply
}

fn send(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    answer(connection, &words)
}

fn number(connection: &mut Connection, name: &str) -> u64 {
    let text = send(connection, "INFO memory");
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    let found = found.unwrap_or_else(|| panic!("INFO has no {name}"));
    found.1.parse().unwrap()
}

fn expect(connection: &mut Connection, wanted: u64, what: &str) {
    let start = Instant::now();
    while number(connection, "lazyfreed_objects") < wanted {
        assert!(start.elapsed() < LIMIT, "fewer than {wanted}: {what}");
        sleep(PAUSE);
    }
    while number(connection, "lazyfree_pending_objects") > 0 {
        assert!(start.elapsed() < LIMIT, "still pending: {what}");
        sleep(PAUSE);
    }
    assert_eq!(number(connection, "lazyfreed_objects"), wanted, "{what}");
}

fn fill_with(
    connection: &mut Connection,
    start: &str,
    part: impl Fn(usize) -> String,
    size: usize,
) {
    let parts: Vec<_> = (1..=size).map(part).collect();
    send(connection, &format!("{start} {}", parts.join(" ")));
}

fn fill_set(connection: &mut Connection, size: usize) {
    fill_with(connection, "SADD large", |place| format!("m{place}"), size);
}

fn fill_hash(connection: &mut Connection, size: usize) {
    fill_with(
        connection,
        "HSET large",
        |place| format!("f{place} v"),
        size,
    );
}

fn fill_sorted_set(connection: &mut Connection, size: usize) {
    fill_with(
        connection,
        "ZADD large",
        |place| format!("1 m{place}"),
        size,
    );
}

fn fill_list(connection: &mut Connection, size: usize) {
    let value = "x".repeat(7000);
    fill_with(connection, "RPUSH large", |_| value.clone(), size);
}

fn fill_stream(connection: &mut Connection, size: usize) {
    for _ in 0..size / 100 {
        let all = request(&[b"XADD", b"large", b"*", b"a", b"b"]).repeat(100);
        connection.send(&[all, request(&[b"PING"])].concat());
        let mut reply = Vec::new();
        while !reply.ends_with(PONG) {
            reply.extend(connection.receive_exactly(1));
        }
    }
}

fn fill_pending(connection: &mut Connection, size: usize) {
    for _ in 0..size {
        send(connection, "XADD large * a b");
    }
    send(connection, "XGROUP CREATE large group 0");
    send(connection, "XREADGROUP GROUP group reader STREAMS large >");
}

fn fill_paths(connection: &mut Connection, size: usize) {
    for place in 0..size {
        send(
            connection,
            &format!("PHSET large path:{place} FIELDS 1 a b"),
        );
    }
}

#[test]
fn only_large_values_are_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("values");
    for (name, fill, small, large) in KINDS {
        for (size, wanted) in [(small, 0), (large, 1)] {
            fill(connection, size);
            run(connection, "CONFIG RESETSTAT", OK);
            run(connection, "UNLINK large", b":1\r\n");
            expect(connection, wanted, &format!("{name} of {size}"));
        }
    }
}

#[test]
fn numbers_and_texts_are_not_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("values");
    fill_with(connection, "SADD large", |place| place.to_string(), 200);
    run(connection, "UNLINK large", b":1\r\n");
    answer(connection, &[b"SET", b"large", &[b'x'; 1_000_000]]);
    run(connection, "UNLINK large", b":1\r\n");
    expect(connection, 0, "numbers and a text");
    fill_with(connection, "SADD large", |place| place.to_string(), 600);
    run(connection, "UNLINK large", b":1\r\n");
    expect(connection, 1, "many numbers");
}

#[test]
fn each_way_to_remove_a_large_value_is_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("removals");
    for (line, wanted) in REMOVALS {
        run(connection, "FLUSHALL SYNC", OK);
        fill_set(connection, 200);
        send(connection, "SADD small a");
        run(connection, "CONFIG RESETSTAT", OK);
        send(connection, line);
        expect(connection, wanted, line);
    }
}

#[test]
fn flushes_count_all_keys_unless_they_are_sync() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("flushes");
    for (line, wanted) in FLUSHES {
        run(connection, "FLUSHALL SYNC", OK);
        run(connection, "SELECT 1", OK);
        run(connection, "SET other 1", OK);
        run(connection, "SELECT 0", OK);
        run(connection, "MSET a 1 b 2", OK);
        fill_set(connection, 200);
        run(connection, "CONFIG RESETSTAT", OK);
        run(connection, line, OK);
        expect(connection, wanted, line);
    }
}
