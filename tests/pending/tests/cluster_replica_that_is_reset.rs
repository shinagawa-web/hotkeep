use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(10);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn connect(servers: &[OwnServer]) -> Vec<Connection> {
    let numbered = servers.iter().enumerate();
    numbered
        .map(|(number, server)| server.connect(&format!("{number}: ")))
        .collect()
}

#[test]
fn the_others_show_a_replica_that_was_reset_as_a_primary() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let mut connections = connect(&servers);
    let id = ask(&mut connections[2], "CLUSTER MYID");
    run(&mut connections[2], "CLUSTER RESET", OK);
    let is_primary = |line: &str| {
        let words: Vec<_> = line.split(' ').collect();
        words[0] == id && words[2..4] == ["master", "-"] && words[7] == "connected"
    };
    let deadline = Instant::now() + LONGEST_WAIT;
    for connection in &mut connections[..2] {
        while !ask(connection, "CLUSTER NODES").lines().any(is_primary) {
            assert!(Instant::now() < deadline, "the replica is still shown");
            sleep(PAUSE);
        }
        connection.send(&request(&[b"CLUSTER", b"SHARDS"]));
        connection.expect_reply(b"*3\r\n");
        while !connection.receive_for(PAUSE).0.is_empty() {}
    }
    let nodes = ask(&mut connections[2], "CLUSTER NODES");
    assert_eq!(nodes.lines().count(), 1, "{nodes}");
}
