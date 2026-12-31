use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, key, request, run, set, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 1000;
const LOOKS: usize = 100;

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn count_keys(connection: &mut Connection) -> String {
    connection.send(&request(&[b"DBSIZE"]));
    receive_line(connection)
}

fn wait_for_keys(connection: &mut Connection, count: usize) {
    let deadline = Instant::now() + PATIENCE;
    while count_keys(connection) != format!(":{count}") {
        assert!(Instant::now() < deadline, "the keys do not arrive");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_past_its_own_limit_keeps_all_keys() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set_many(&mut writer, "key", 0..KEYS, 100);
    let follow = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &follow, OK);
    wait_for_keys(&mut reader, KEYS);
    run(&mut reader, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    run(&mut reader, "CONFIG SET maxmemory 1", OK);
    set(&mut writer, &key("key", KEYS), b"late");
    wait_for_keys(&mut reader, KEYS + 1);
    for _ in 0..LOOKS {
        assert_eq!(count_keys(&mut reader), format!(":{}", KEYS + 1));
    }
}
