use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const TIME_TO_ARRIVE: Duration = Duration::from_millis(100);
const WRITES: usize = 1200;
const ROUNDS: usize = 20;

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

fn check_kept(primary: &OwnServer, replica: &OwnServer, change: &str, round: usize) {
    let mut writer = primary.connect("writer: ");
    let mut taker = replica.connect("taker: ");
    let [first, end] = [round * WRITES, (round + 1) * WRITES];
    write(&mut writer, first..first + 1);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", PATIENCE);
    replica.pause();
    write(&mut writer, first + 1..end);
    sleep(TIME_TO_ARRIVE);
    replica.go_on();
    run(&mut taker, change, OK);
    wait_for_line(&mut taker, "INFO replication", "role:master");
    run(&mut taker, "DBSIZE", format!(":{end}\r\n").as_bytes());
}

#[test]
fn a_replica_that_takes_over_first_reads_the_writes_that_wait() {
    let servers = start_cluster_with_replicas(3, &[0]);
    let pair = [&servers[0], &servers[3]];
    for round in 0..ROUNDS {
        let [primary, replica] = [pair[round % 2], pair[(round + 1) % 2]];
        check_kept(primary, replica, "CLUSTER FAILOVER TAKEOVER", round);
        let mut old = primary.connect("old primary: ");
        wait_for_line(&mut old, "INFO replication", "master_link_status:up");
        let mut new = replica.connect("new primary: ");
        wait_for_line(&mut new, "CLUSTER INFO", "cluster_state:ok");
    }
}

#[test]
fn a_replica_that_leaves_first_reads_the_writes_that_wait() {
    let [primary, replica] = [start_server(), start_server()];
    let mut reader = replica.connect("reader: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    for round in 0..ROUNDS {
        run(&mut reader, &follow, OK);
        wait_for_line(&mut reader, "INFO replication", "master_link_status:up");
        check_kept(&primary, &replica, "REPLICAOF NO ONE", round);
    }
}
