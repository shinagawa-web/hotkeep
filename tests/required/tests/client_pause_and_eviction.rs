use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(200);
const PAUSE: Duration = Duration::from_millis(10);

fn evicted(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut counts = text
        .lines()
        .filter_map(|line| line.strip_prefix("evicted_keys:"));
    counts.next().unwrap().to_string()
}

#[test]
fn keys_leave_for_the_limit_only_after_a_pause() {
    let server = start_server();
    let mut client = server.connect("client: ");
    run(&mut client, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    run(&mut client, "SET key value", OK);
    run(&mut client, "CLIENT PAUSE 60000 WRITE", OK);
    run(&mut client, "CONFIG SET maxmemory 1", OK);
    sleep(QUIET);
    assert_eq!(evicted(&mut client), "0");
    run(&mut client, "CLIENT UNPAUSE", OK);
    let deadline = Instant::now() + PATIENCE;
    while evicted(&mut client) != "1" {
        assert!(Instant::now() < deadline, "the key stays");
        sleep(PAUSE);
    }
    run(&mut client, "EXISTS key", b":0\r\n");
}
