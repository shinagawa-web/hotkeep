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

fn wait_for_import(connection: &mut Connection) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        run(connection, "ASKING", OK);
        connection.send(&request(&[b"GET", b"{aga}1"]));
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        if reply == b"$-1\r\n" {
            return;
        }
        assert!(Instant::now() < deadline, "the slot is not open");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_answers_asked_commands_only_after_readonly() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let [mut source, mut target, mut replica] =
        [0, 1, 2].map(|number| servers[number].connect(&format!("{number}: ")));
    let moved = format!("-MOVED 609 127.0.0.1:{}\r\n", servers[0].port());
    let id = ask(&mut source, "CLUSTER MYID");
    let import = format!("CLUSTER SETSLOT 609 IMPORTING {id}");
    run(&mut target, &import, OK);
    wait_for_nodes(&mut replica, &format!("[609-<-{id}]"));
    run(&mut replica, "READONLY", OK);
    wait_for_import(&mut replica);
    run(&mut replica, "READWRITE", OK);
    for line in [
        "GET {aga}1",
        "MGET {aga}1 {aga}2",
        "SET {aga}1 value",
        "SPUBLISH {aga} text",
        "SSUBSCRIBE {aga}",
    ] {
        run(&mut replica, "ASKING", OK);
        run(&mut replica, line, moved.as_bytes());
    }
    run(&mut replica, "READONLY", OK);
    run(&mut replica, "ASKING", OK);
    run(&mut replica, "GET {aga}1", b"$-1\r\n");
}
