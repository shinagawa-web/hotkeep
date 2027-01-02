use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, request, run, start_server};

const NAME: &str = "used_active_time_main_thread:";

fn active_time(connection: &mut Connection) -> f64 {
    connection.send(&[request(&[b"INFO", b"cpu"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let text = String::from_utf8(reply).unwrap();
    let time = text.lines().find_map(|line| line.strip_prefix(NAME));
    let time = time.unwrap_or_else(|| panic!("INFO has no {NAME} {text}"));
    let (_, parts) = time.split_once('.').unwrap();
    assert_eq!(parts.len(), 6, "{time}");
    time.parse().unwrap()
}

#[test]
fn work_adds_to_the_time_and_waiting_does_not() {
    let server = start_server();
    let mut connection = server.connect("active time: ");
    run(&mut connection, "SET key value", OK);
    let first = active_time(&mut connection);
    assert!(first > 0.0);
    sleep(Duration::from_millis(600));
    let waited = active_time(&mut connection);
    assert!(waited >= first && waited - first < 0.3, "{first} {waited}");
    let script = b"local sum = 0 for i = 1, 20000000 do sum = sum + i end return 1";
    connection.send(&request(&[b"EVAL", script, b"0"]));
    connection.expect_reply(b":1\r\n");
    let worked = active_time(&mut connection);
    assert!(worked - waited > 0.02, "{waited} {worked}");
}
