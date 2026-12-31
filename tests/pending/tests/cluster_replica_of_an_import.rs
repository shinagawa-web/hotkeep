use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_cluster_with_replicas};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(10);
const SLOT: usize = 609;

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

fn wait_for_nodes(connection: &mut Connection, is_met: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met(&ask(connection, "CLUSTER NODES")) {
        assert!(Instant::now() < deadline, "the slot is not shown");
        sleep(PAUSE);
    }
}

fn wait_for_asked(connection: &mut Connection, line: &str, expected: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        run(connection, "ASKING", OK);
        connection.send(&request(&words));
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        if reply == expected {
            return;
        }
        assert!(Instant::now() < deadline, "{line} is answered otherwise");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_answers_asked_reads_of_an_imported_slot() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let [mut source, mut target, mut replica] =
        [0, 1, 2].map(|number| servers[number].connect(&format!("{number}: ")));
    let moved = format!("-MOVED {SLOT} 127.0.0.1:{}\r\n", servers[0].port());
    let moved = moved.as_bytes();
    let id = ask(&mut source, "CLUSTER MYID");
    run(
        &mut target,
        &format!("CLUSTER SETSLOT {SLOT} IMPORTING {id}"),
        OK,
    );
    let shown = format!("[{SLOT}-<-{id}]");
    wait_for_nodes(&mut replica, |nodes| nodes.contains(&shown));

    let again = b"-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
    run(&mut replica, "READONLY", OK);
    run(&mut replica, "MGET {aga}1 {aga}2", moved);
    run(&mut replica, "GET {aga}1", moved);
    wait_for_asked(&mut replica, "MGET {aga}1 {aga}2", again);
    run(&mut replica, "ASKING", OK);
    run(&mut replica, "GET {aga}1", b"$-1\r\n");
    run(&mut replica, "GET {aga}1", moved);

    run(&mut target, "ASKING", OK);
    run(&mut target, "SET {aga}1 value", OK);
    run(&mut target, "WAIT 1 0", b":1\r\n");
    run(&mut replica, "ASKING", OK);
    run(&mut replica, "GET {aga}1", b"$5\r\nvalue\r\n");
    run(&mut replica, "ASKING", OK);
    run(&mut replica, "MGET {aga}1 {aga}2", again);

    run(&mut target, &format!("CLUSTER SETSLOT {SLOT} STABLE"), OK);
    wait_for_nodes(&mut replica, |nodes| !nodes.contains(&shown));
    wait_for_asked(&mut replica, "MGET {aga}1 {aga}2", moved);
}
