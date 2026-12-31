use std::sync::Barrier;
use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, key, request, run, start_server};

const KEYS: usize = 20;
const FLUSHING: usize = 2;
const ROUNDS: usize = 300;

fn command(name: &str, words: &[Vec<u8>]) -> Vec<u8> {
    let words = words.iter().map(Vec::as_slice);
    let words: Vec<_> = [name.as_bytes()].into_iter().chain(words).collect();
    request(&words)
}

fn in_both_databases(line: &[u8]) -> Vec<u8> {
    let [start, end] = [b"MULTI", b"EXEC".as_slice()].map(|name| request(&[name]));
    let [first, second] = [b"0", b"5"].map(|database| request(&[b"SELECT", database]));
    [&start, &first, line, &second, line, &end].concat()
}

fn queued() -> Vec<u8> {
    [OK, &b"+QUEUED\r\n".repeat(4), b"*4\r\n"].concat()
}

fn read_count(connection: &mut Connection) -> Vec<u8> {
    connection.expect_reply(OK);
    let mut line = connection.receive_exactly(4);
    if !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn wait_until_blocked(connection: &mut Connection) {
    let start = Instant::now();
    let mut text = Vec::new();
    while !text.ends_with(b"blocked_clients:1\r\n") {
        assert!(start.elapsed() < Duration::from_secs(10), "no client waits");
        connection.send(&request(&[b"INFO", b"clients"]));
        let mut length = connection.receive_exactly(4);
        while !length.ends_with(b"\r\n") {
            length.extend(connection.receive_exactly(1));
        }
        let length = str::from_utf8(&length[1..length.len() - 2]).unwrap();
        text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
        let end = text
            .windows(19)
            .position(|part| part == b"blocked_clients:1\r\n");
        text.truncate(end.map_or(0, |end| end + 19));
    }
}

fn change_both(server: &OwnServer) {
    let mut connection = server.connect("the client that writes: ");
    let keys: Vec<_> = (0..KEYS).map(|number| key("together", number)).collect();
    let pairs = keys.iter().flat_map(|key| [key.clone(), key.clone()]);
    let set = in_both_databases(&command("MSET", &pairs.collect::<Vec<_>>()));
    let delete = in_both_databases(&command("DEL", &keys));
    let all = format!(":{KEYS}\r\n").into_bytes();
    for _ in 0..ROUNDS {
        exchange(
            &mut connection,
            &set,
            &[&queued(), &OK.repeat(4)[..]].concat(),
        );
        exchange(&mut connection, &delete, &queued());
        let counts = [(); 2].map(|()| read_count(&mut connection));
        assert_eq!(counts[0], counts[1], "a flush saw a part of a transaction");
        assert!(counts[0] == b":0\r\n" || counts[0] == all, "{counts:?}");
    }
}

fn flush(server: &OwnServer) {
    let mut connection = server.connect("a client that flushes: ");
    for _ in 0..ROUNDS {
        run(&mut connection, "FLUSHALL", OK);
    }
}

#[test]
fn transactions_in_two_databases_are_removed_whole() {
    let server = start_server();
    let ready = Barrier::new(FLUSHING + 1);
    scope(|scope| {
        for _ in 0..FLUSHING {
            scope.spawn(|| {
                ready.wait();
                flush(&server);
            });
        }
        ready.wait();
        change_both(&server);
    });
}

#[test]
fn watched_and_awaited_keys_of_another_database() {
    let server = start_server();
    let [mut other, mut watcher, mut waiter] =
        ["other: ", "watcher: ", "waiter: "].map(|name| server.connect(name));
    for (watched, reply) in [
        ("present", b"*-1\r\n".as_slice()),
        ("missing", b"*1\r\n+PONG\r\n"),
    ] {
        run(&mut watcher, "SELECT 5", OK);
        run(&mut watcher, "SET present value", OK);
        run(&mut watcher, &format!("WATCH {watched}"), OK);
        run(&mut other, "FLUSHALL", OK);
        run(&mut watcher, "DBSIZE", b":0\r\n");
        run(&mut watcher, "MULTI", OK);
        run(&mut watcher, "PING", b"+QUEUED\r\n");
        run(&mut watcher, "EXEC", reply);
    }
    run(&mut waiter, "SELECT 5", OK);
    waiter.send(&request(&[b"BLPOP", b"list", b"0"]));
    wait_until_blocked(&mut other);
    run(&mut other, "FLUSHALL", OK);
    run(&mut watcher, "RPUSH list a", b":1\r\n");
    waiter.expect_reply(b"*2\r\n$4\r\nlist\r\n$1\r\na\r\n");
}
