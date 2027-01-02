use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);

fn time_left(connection: &mut Connection) -> Option<u64> {
    connection.send(&request(&[b"INFO", b"server"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let left = lines.find_map(|line| line.strip_prefix("shutdown_in_milliseconds:"));
    left.map(|left| left.parse().unwrap())
}

#[test]
fn info_shows_how_long_a_shutdown_still_waits() {
    let [primary, replica] = [start_server(), start_server()];
    let [mut writer, mut reader] = [primary.connect("writer: "), replica.connect("reader: ")];
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    run(&mut writer, "SET key 1", OK);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", LONGEST_WAIT);
    run(&mut writer, "CONFIG SET shutdown-timeout 100", OK);
    replica.pause();
    run(&mut writer, "SET key 2", OK);
    assert_eq!(time_left(&mut writer), None);
    let mut ending = primary.connect("ending: ");
    ending.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    let deadline = Instant::now() + LONGEST_WAIT;
    let first = loop {
        if let Some(left) = time_left(&mut writer) {
            break left;
        }
        assert!(Instant::now() < deadline, "no shutdown is seen");
        sleep(PAUSE);
    };
    assert!((70_000..=100_000).contains(&first), "{first}");
    sleep(Duration::from_millis(300));
    let second = time_left(&mut writer).unwrap();
    assert!(second < first && second > 50_000, "{first} {second}");
    run(&mut writer, "SHUTDOWN ABORT", OK);
    assert_eq!(time_left(&mut writer), None);
    replica.go_on();
}
