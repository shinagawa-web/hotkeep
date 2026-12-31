use std::sync::Barrier;
use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, key, request, run, start_server};

const KEYS: usize = 40;
const FLUSHING: usize = 3;
const WORK: Duration = Duration::from_millis(1000);

fn command(name: &str, words: &[Vec<u8>]) -> Vec<u8> {
    let words = words.iter().map(Vec::as_slice);
    let words: Vec<_> = [name.as_bytes()].into_iter().chain(words).collect();
    request(&words)
}

fn read_count(connection: &mut Connection) -> usize {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let digits = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn read_keyspace(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"keyspace"]));
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length: usize = str::from_utf8(&line[1..line.len() - 2])
        .unwrap()
        .parse()
        .unwrap();
    let text = connection.receive_exactly(length + 2);
    String::from_utf8(text).unwrap()
}

fn flush_all_the_time(server: &OwnServer, name: &str, end: Instant) {
    let mut connection = server.connect("a client that flushes: ");
    while Instant::now() < end {
        run(&mut connection, name, OK);
    }
}

fn change_all(server: &OwnServer, end: Instant) -> Vec<usize> {
    let mut connection = server.connect("the client that writes: ");
    let keys: Vec<_> = (0..KEYS).map(|number| key("together", number)).collect();
    let pairs = keys.iter().flat_map(|key| [key.clone(), key.clone()]);
    let set = command("MSET", &pairs.collect::<Vec<_>>());
    let delete = command("DEL", &keys);
    let mut found = Vec::new();
    while Instant::now() < end {
        exchange(&mut connection, &set, OK);
        connection.send(&delete);
        found.push(read_count(&mut connection));
    }
    found
}

fn expect_all_or_none(name: &str) {
    let server = start_server();
    let ready = Barrier::new(FLUSHING + 1);
    let found = scope(|scope| {
        for _ in 0..FLUSHING {
            scope.spawn(|| {
                ready.wait();
                flush_all_the_time(&server, name, Instant::now() + WORK);
            });
        }
        ready.wait();
        change_all(&server, Instant::now() + WORK)
    });
    let partial = found.iter().find(|count| **count % KEYS > 0);
    assert_eq!(partial, None, "{name} removed a part of an MSET");
    let mut connection = server.connect("the last client: ");
    run(&mut connection, "DBSIZE", b":0\r\n");
    run(&mut connection, "SET last value", OK);
    let keyspace = read_keyspace(&mut connection);
    assert!(keyspace.contains("db0:keys=1,expires=0,"), "{keyspace}");
}

#[test]
fn flushdb_removes_all_or_nothing_of_a_command() {
    expect_all_or_none("FLUSHDB");
}

#[test]
fn flushall_removes_all_or_nothing_of_a_command() {
    expect_all_or_none("FLUSHALL");
}

#[test]
fn removed_keys_are_no_longer_counted() {
    let server = start_server();
    let mut connection = server.connect("");
    for flush in ["FLUSHDB", "FLUSHALL"] {
        for (line, reply) in [
            ("SET plain value", OK),
            ("SET ending value EX 5000", OK),
            ("HSET hash a 1 b 2", b":2\r\n"),
            ("HEXPIRE hash 5000 FIELDS 1 a", b"*1\r\n:1\r\n"),
            ("EXPIRE hash 6000", b":1\r\n"),
            (flush, OK),
            ("DBSIZE", b":0\r\n"),
            ("SET plain value", OK),
        ] {
            run(&mut connection, line, reply);
        }
        let keyspace = read_keyspace(&mut connection);
        let expected = "db0:keys=1,expires=0,avg_ttl=0,keys_with_volatile_items=0\r\n";
        assert!(keyspace.contains(expected), "{flush}: {keyspace}");
    }
}
