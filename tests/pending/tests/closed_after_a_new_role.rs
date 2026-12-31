use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const CHANGED: &[u8] = b"-UNBLOCKED force unblock from blocking operation, \
    instance state changed (master -> replica?)\r\n";

fn words(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn list_clients(connection: &mut Connection) -> String {
    connection.send(&words("CLIENT LIST"));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn check(line: &str) {
    let [server, other] = [start_server(), start_server()];
    let mut waiting = server.connect("waiting: ");
    let mut connection = server.connect("other: ");
    run(&mut waiting, "SET key value", OK);
    run(&mut waiting, "XGROUP CREATE stream group 0 MKSTREAM", OK);
    waiting.send(&[words(line), words("PING")].concat());
    let deadline = Instant::now() + PATIENCE;
    while !list_clients(&mut connection).contains("flags=b") {
        assert!(Instant::now() < deadline, "the client does not wait");
        sleep(PAUSE);
    }
    let follow = format!("REPLICAOF 127.0.0.1 {}", other.port());
    run(&mut connection, &follow, OK);
    waiting.expect_reply_within(CHANGED, PATIENCE);
    assert_eq!(waiting.receive_for(PATIENCE), (Vec::new(), true));
}

#[test]
fn a_waiting_pop_ends_with_its_connection() {
    check("BLPOP nothing 0");
}

#[test]
fn a_waiting_read_of_a_group_ends_with_its_connection() {
    check("XREADGROUP GROUP group reader BLOCK 0 STREAMS stream >");
}

#[test]
fn wait_ends_with_its_connection() {
    check("WAIT 1 0");
}
