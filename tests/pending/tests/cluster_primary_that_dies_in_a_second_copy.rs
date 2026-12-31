use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_cluster_with_replicas};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(1);
const VALUES: usize = 60;
const VALUE: usize = 1_000_000;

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
fn a_replica_that_copies_again_takes_over_with_the_data_it_has() {
    let servers = start_cluster_with_replicas(3, &[0]);
    let mut primary = servers[0].connect("primary: ");
    let mut replica = servers[3].connect("replica: ");
    let value = vec![b'v'; VALUE];
    for number in 0..VALUES {
        let key = format!("{{b}}{number}");
        primary.send(&request(&[b"SET", key.as_bytes(), &value]));
        primary.expect_reply(OK);
    }
    run(&mut primary, "SET {b}last yes", OK);
    run(&mut primary, "WAIT 1 20000", b":1\r\n");

    run(&mut primary, "CLIENT KILL TYPE replica", b":1\r\n");
    wait_for_line(&mut primary, "INFO replication", "connected_slaves:1");
    servers[0].kill();

    wait_for_line(&mut replica, "INFO replication", "role:master");
    wait_for_line(&mut replica, "CLUSTER INFO", "cluster_state:ok");
    assert_eq!(ask(&mut replica, "GET {b}last"), "yes");
}
