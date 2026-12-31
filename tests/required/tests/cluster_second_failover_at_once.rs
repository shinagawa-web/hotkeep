use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_cluster_with_replicas};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(10);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let Some(length) = reply.strip_prefix('$') else {
        return reply;
    };
    let text = connection.receive_exactly(length.trim_end().parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, part: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !ask(connection, line).contains(part) {
        assert!(Instant::now() < deadline, "{line} without {part}");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_takes_over_from_a_primary_that_it_never_reached() {
    let servers = start_cluster_with_replicas(3, &[0, 0]);
    let mut connections: Vec<_> = servers
        .iter()
        .map(|server| server.connect("member: "))
        .collect();
    let [first, second, third, next, last] = &mut connections[..] else {
        panic!("the cluster has another size");
    };
    run(first, "SET text value", OK);
    run(first, "WAIT 2 10000", b":2\r\n");
    servers[4].pause();
    run(next, "CLUSTER FAILOVER", OK);
    let id = ask(next, "CLUSTER MYID");
    let followed = format!("slave {}", id.trim_end());
    for member in [first, second, third] {
        wait_for(member, "CLUSTER NODES", &followed);
    }
    servers[0].pause();
    servers[3].pause();
    servers[4].go_on();
    wait_for(last, "INFO replication", "role:master");
    wait_for(last, "GET text", "value");
}
