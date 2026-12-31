use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";

fn ask(connection: &mut Connection, question: &str) -> String {
    let words: Vec<_> = question.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    if start.starts_with("$-1") {
        return start;
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn wait_for_line(connection: &mut Connection, question: &str, line: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = ask(connection, question);
        if reply.contains(line) {
            return;
        }
        assert!(Instant::now() < deadline, "no {line} in {reply}");
        sleep(PAUSE);
    }
}

#[test]
fn replica_that_sees_an_aborted_failover_late_stays_a_replica() {
    let [primary, replica] = [start_server(), start_server()];
    let mut first = primary.connect("first: ");
    let mut second = replica.connect("second: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut second, &follow, OK);
    wait_for_line(&mut first, "INFO replication", "state=online");
    wait_for_line(&mut second, "INFO replication", "master_link_status:up");

    replica.pause();
    run(&mut first, "SET unseen 1", OK);
    let target = format!("127.0.0.1 {}", replica.port());
    let failover = format!("FAILOVER TO {target} TIMEOUT 50 FORCE");
    run(&mut first, &failover, OK);
    let running = "master_failover_state:failover-in-progress";
    wait_for_line(&mut first, "INFO replication", running);
    sleep(Duration::from_millis(500));
    run(&mut first, "FAILOVER ABORT", OK);
    let ended = "master_failover_state:no-failover";
    wait_for_line(&mut first, "INFO replication", ended);
    run(&mut first, "SET after yes", OK);
    replica.go_on();

    wait_for_line(&mut second, "GET after", "yes");
    run(&mut second, "SET other 1", READ_ONLY);
}
