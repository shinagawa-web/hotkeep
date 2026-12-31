use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{OK, bulk, request, run, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 50_000;
const SIZE: usize = 1000;
const STARTED: &[u8] = b"+Background saving started\r\n";

#[test]
fn shutdown_save_stops_a_running_save_and_saves_again() {
    let server = start_server();
    let mut connection = server.connect("");
    set_many(&mut connection, "key", 0..KEYS, SIZE);
    let late = request(&[b"SET", b"late", b"change"]);
    connection.send(&[request(&[b"BGSAVE"]), late].concat());
    connection.expect_reply(&[STARTED, OK].concat());
    connection.send(&request(&[b"SHUTDOWN", b"SAVE"]));
    let deadline = Instant::now() + PATIENCE;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "the server does not end");
        sleep(PAUSE);
    }
    assert!(server.ended().unwrap().success());
    server.start_again();
    let mut connection = server.connect("started again: ");
    connection.send(&request(&[b"PING"]));
    while connection.receive_exactly(1) == b"-" {
        while connection.receive_exactly(1) != b"\n" {}
        sleep(PAUSE);
        connection.send(&request(&[b"PING"]));
    }
    connection.expect_reply(b"PONG\r\n");
    run(&mut connection, "GET late", &bulk(b"change"));
    let count = format!(":{}\r\n", KEYS + 1);
    run(&mut connection, "DBSIZE", count.as_bytes());
}
