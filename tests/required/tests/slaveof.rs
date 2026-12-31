use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, get, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const LONG_ENOUGH_TO_ARRIVE: Duration = Duration::from_millis(200);
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn wait_for_key(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if receive_line(connection) == ":1" {
            return;
        }
        assert!(Instant::now() < deadline, "the key {key} does not arrive");
        sleep(PAUSE);
    }
}

fn follow(replica: &mut Connection, primary: &OwnServer) {
    let line = format!("SLAVEOF 127.0.0.1 {}", primary.port());
    run(replica, &line, OK);
}

#[test]
fn a_server_follows_another_with_slaveof() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set(&mut writer, b"before", b"1");
    set(&mut reader, b"own", b"gone");
    follow(&mut reader, &primary);
    wait_for_key(&mut reader, "before");
    get(&mut reader, b"before", b"$1\r\n1\r\n");
    run(&mut reader, "EXISTS own", b":0\r\n");
    set(&mut writer, b"after", b"2");
    wait_for_key(&mut reader, "after");
    get(&mut reader, b"after", b"$1\r\n2\r\n");
    run(&mut reader, "SET before 3", READ_ONLY);
}

#[test]
fn slaveof_no_one_stops_and_keeps_the_keys() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set(&mut writer, b"key", b"value");
    follow(&mut reader, &primary);
    wait_for_key(&mut reader, "key");
    run(&mut reader, "SLAVEOF NO ONE", OK);
    get(&mut reader, b"key", b"$5\r\nvalue\r\n");
    set(&mut reader, b"key", b"own");
    set(&mut writer, b"late", b"1");
    sleep(LONG_ENOUGH_TO_ARRIVE);
    get(&mut writer, b"key", b"$5\r\nvalue\r\n");
    get(&mut reader, b"key", b"$3\r\nown\r\n");
    run(&mut reader, "DBSIZE", b":1\r\n");
}
