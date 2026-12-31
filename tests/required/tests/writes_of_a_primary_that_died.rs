use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const TIME_TO_ARRIVE: Duration = Duration::from_millis(100);
const WRITES: usize = 1000;
const PARTS: usize = 40;

fn ask(connection: &mut Connection, question: &str) -> String {
    let words: Vec<_> = question.split(' ').map(str::as_bytes).collect();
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

fn wait_for_line(connection: &mut Connection, question: &str, line: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !ask(connection, question).contains(line) {
        assert!(Instant::now() < deadline, "no {line}");
        sleep(PAUSE);
    }
}

fn write(connection: &mut Connection, numbers: Range<usize>) {
    let count = numbers.len();
    let write = |number| request(&[b"SET", format!("{{b}}{number}").as_bytes(), b"value"]);
    connection.send(&numbers.flat_map(write).collect::<Vec<_>>());
    connection.expect_reply(&OK.repeat(count));
}

fn check_kept(primary: &OwnServer, replica: &OwnServer, change: Option<&str>) {
    let mut writer = primary.connect("writer: ");
    let mut taker = replica.connect("taker: ");
    write(&mut writer, 0..1);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", PATIENCE);
    replica.pause();
    let length = WRITES / PARTS;
    for part in 0..PARTS {
        write(&mut writer, part * length..(part + 1) * length);
    }
    sleep(TIME_TO_ARRIVE);
    primary.kill();
    replica.go_on();
    if let Some(change) = change {
        run(&mut taker, change, OK);
    }
    wait_for_line(&mut taker, "INFO replication", "role:master");
    run(&mut taker, "DBSIZE", format!(":{WRITES}\r\n").as_bytes());
}

#[test]
fn a_replica_that_is_elected_has_the_writes_that_arrived() {
    let servers = start_cluster_with_replicas(3, &[0]);
    check_kept(&servers[0], &servers[3], None);
}

#[test]
fn a_replica_that_leaves_has_the_writes_that_arrived() {
    let [primary, replica] = [start_server(), start_server()];
    let mut reader = replica.connect("reader: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &follow, OK);
    wait_for_line(&mut reader, "INFO replication", "master_link_status:up");
    check_kept(&primary, &replica, Some("REPLICAOF NO ONE"));
}
