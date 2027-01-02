use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const NAMES: [&str; 2] = ["rdb_last_load_keys_expired:", "rdb_last_load_keys_loaded:"];

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn loaded(connection: &mut Connection) -> [u64; 2] {
    let text = ask(connection, "INFO persistence");
    NAMES.map(|name| {
        let line = text.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap().parse().unwrap()
    })
}

fn follow(replica: &mut Connection, primary: &OwnServer) {
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(replica, &line, OK);
    let deadline = Instant::now() + LIMIT;
    while !ask(replica, "INFO replication").contains("master_link_status:up") {
        assert!(Instant::now() < deadline, "the copy does not arrive");
        sleep(PAUSE);
    }
}

#[test]
fn the_keys_of_a_copy_are_counted() {
    let [primary, replica] = [start_server(), start_server()];
    let writer = &mut primary.connect("primary: ");
    let reader = &mut replica.connect("replica: ");
    for line in ["SET own 1", "SET short 2 PX 400", "SAVE"] {
        run(reader, line, OK);
    }
    sleep(Duration::from_millis(450));
    replica.start_again();
    let reader = &mut replica.connect("replica: ");
    assert_eq!(loaded(reader), [1, 1]);
    run(writer, "MSET first 1 second 2 third 3", OK);
    run(writer, "SET ending 4 EX 1000", OK);
    run(writer, "SELECT 3", OK);
    run(writer, "RPUSH list a b c", b":3\r\n");
    follow(reader, &primary);
    assert_eq!(loaded(reader), [0, 5]);
    run(writer, "SET later 5", OK);
    run(writer, "WAIT 1 0", b":1\r\n");
    run(reader, "CONFIG RESETSTAT", OK);
    assert_eq!(loaded(reader), [0, 5]);
    assert_eq!(loaded(writer), [0, 0]);
    run(reader, "REPLICAOF NO ONE", OK);
    assert_eq!(loaded(reader), [0, 5]);
    run(writer, "FLUSHALL", OK);
    follow(reader, &primary);
    assert_eq!(loaded(reader), [0, 0]);
}
