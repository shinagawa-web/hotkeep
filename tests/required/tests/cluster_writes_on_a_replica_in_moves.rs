use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_cluster_with_replicas};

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

fn wait_for_nodes(connection: &mut Connection, shown: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !ask(connection, "CLUSTER NODES").contains(shown) {
        assert!(Instant::now() < deadline, "the slot is not shown");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_sends_writes_of_missing_keys_to_the_next_owner() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let [mut source, mut target, mut replica] =
        [0, 1, 2].map(|number| servers[number].connect(&format!("{number}: ")));
    let moved = format!("-MOVED 609 127.0.0.1:{}\r\n", servers[0].port());
    let sent = format!("-ASK 609 127.0.0.1:{}\r\n", servers[1].port());
    let [moved, sent] = [moved.as_bytes(), sent.as_bytes()];
    let again = b"-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
    let id = ask(&mut target, "CLUSTER MYID");
    run(&mut source, "SET {aga}1 value", OK);
    run(&mut source, "WAIT 1 0", b":1\r\n");
    let export = format!("CLUSTER SETSLOT 609 MIGRATING {id}");
    run(&mut source, &export, OK);
    wait_for_nodes(&mut replica, &format!("[609->-{id}]"));
    run(&mut replica, "SET {aga}2 value", moved);
    run(&mut replica, "READONLY", OK);
    run(&mut replica, "GET {aga}1", b"$5\r\nvalue\r\n");
    run(&mut replica, "SET {aga}1 value", moved);
    run(&mut replica, "SET {aga}2 value", sent);
    run(&mut replica, "BLPOP {aga}2 1", sent);
    run(&mut replica, "MSET {aga}1 value {aga}2 value", again);
}
