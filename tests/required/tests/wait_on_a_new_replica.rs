use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const CHANGED: &[u8] = b"-UNBLOCKED force unblock from blocking operation, \
    instance state changed (master -> replica?)\r\n";

fn list_clients(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLIENT", b"LIST"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn wait_until_blocked(connection: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    while !list_clients(connection).contains("flags=b") {
        assert!(Instant::now() < deadline, "the client does not wait");
        sleep(PAUSE);
    }
}

fn check(line: &str) {
    let [server, other] = [start_server(), start_server()];
    let mut waiting = server.connect("waiting: ");
    let mut connection = server.connect("other: ");
    run(&mut waiting, "SET key value", OK);
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    waiting.send(&request(&words));
    wait_until_blocked(&mut connection);
    let follow = format!("REPLICAOF 127.0.0.1 {}", other.port());
    run(&mut connection, &follow, OK);
    waiting.expect_reply_within(CHANGED, PATIENCE);
}

#[test]
fn wait_without_an_end_is_told_of_the_change() {
    check("WAIT 1 0");
}

#[test]
fn wait_with_a_time_is_told_of_the_change() {
    check("WAIT 1 3600000");
}
