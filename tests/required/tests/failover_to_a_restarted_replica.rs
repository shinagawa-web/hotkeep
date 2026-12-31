use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);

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
fn failover_to_a_replica_that_lost_its_data_keeps_the_primary() {
    let primary = start_server();
    let port = primary.port().to_string();
    let replica = start_server_with(&["--replicaof", "127.0.0.1", &port], &[]);
    let mut first = primary.connect("first: ");
    run(&mut first, "SET kept yes", OK);
    wait_for_line(&mut first, "INFO replication", "state=online");

    replica.pause();
    let target = format!("127.0.0.1 {}", replica.port());
    let failover = format!("FAILOVER TO {target} TIMEOUT 50 FORCE");
    run(&mut first, &failover, OK);
    let running = "master_failover_state:failover-in-progress";
    wait_for_line(&mut first, "INFO replication", running);
    replica.start_again();

    let ended = "master_failover_state:no-failover";
    wait_for_line(&mut first, "INFO replication", ended);
    wait_for_line(&mut first, "INFO replication", "role:master");
    wait_for_line(&mut first, "GET kept", "yes");
    run(&mut first, "SET after yes", OK);
    let mut second = replica.connect("second: ");
    wait_for_line(&mut second, "GET kept", "yes");
    wait_for_line(&mut second, "GET after", "yes");
}
