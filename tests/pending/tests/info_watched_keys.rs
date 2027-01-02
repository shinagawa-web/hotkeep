use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn information(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"clients"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn expect_watched(connection: &mut Connection, clients: usize, keys: usize) {
    let wanted = [
        format!("watching_clients:{clients}\r\n"),
        format!("total_watched_keys:{keys}\r\n"),
    ];
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection);
        if wanted.iter().all(|line| text.contains(line)) {
            return;
        }
        assert!(Instant::now() < deadline, "not {wanted:?}: {text}");
        sleep(PAUSE);
    }
}

#[test]
fn watched_keys_are_counted_once() {
    let server = start_server();
    let connection = &mut server.connect("");
    let [one, other] = &mut ["one: ", "other: "].map(|name| server.connect(name));
    expect_watched(connection, 0, 0);
    run(one, "WATCH a b a", OK);
    expect_watched(connection, 1, 2);
    run(other, "WATCH b c", OK);
    expect_watched(connection, 2, 3);
    run(connection, "CONFIG RESETSTAT", OK);
    expect_watched(connection, 2, 3);
    run(one, "UNWATCH", OK);
    expect_watched(connection, 1, 2);
    run(one, "SELECT 1", OK);
    run(one, "WATCH b", OK);
    expect_watched(connection, 2, 3);
    run(one, "MULTI", OK);
    run(one, "EXEC", b"*0\r\n");
    expect_watched(connection, 1, 2);
}

#[test]
fn a_client_with_a_changed_key_watches_nothing() {
    let server = start_server();
    let connection = &mut server.connect("");
    let [one, other] = &mut ["one: ", "other: "].map(|name| server.connect(name));
    run(one, "WATCH a b", OK);
    run(other, "WATCH b c", OK);
    run(connection, "SET a 1", OK);
    expect_watched(connection, 1, 2);
    run(one, "WATCH d", OK);
    expect_watched(connection, 1, 2);
    run(one, "MULTI", OK);
    run(one, "EXEC", b"*-1\r\n");
    run(one, "WATCH d", OK);
    expect_watched(connection, 2, 3);
}

#[test]
fn a_client_that_leaves_watches_nothing() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut other = server.connect("other: ");
    run(&mut other, "WATCH a b", OK);
    expect_watched(connection, 1, 2);
    drop(other);
    expect_watched(connection, 0, 0);
}
