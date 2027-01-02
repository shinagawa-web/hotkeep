use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, request, run, start_cluster_with_replicas, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(30);
const LONGER_THAN_AN_ELECTION: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(10);
const NAME: &str = "cluster-replica-no-failover";
const OLD_NAME: &str = "cluster-slave-no-failover";

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let shown = ask(connection, line);
        if shown.contains(wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "{wanted} is not in {shown}");
        sleep(PAUSE);
    }
}

fn switch(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

#[test]
fn the_setting_has_two_names() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in [NAME, OLD_NAME] {
        for value in ["yes", "if-empty", "no"] {
            run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
            for shown in [NAME, OLD_NAME] {
                let reply = array(&[shown, value]);
                run(&mut connection, &format!("CONFIG GET {shown}"), &reply);
            }
        }
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let reason = "argument(s) must be one of the following: no, yes, if-empty";
        let error = format!("{start} '{name}') - {reason}\r\n");
        let line = format!("CONFIG SET {name} perhaps");
        run(&mut connection, &line, error.as_bytes());
    }
    let shown = ask(&mut connection, &format!("CONFIG INFO {NAME}"));
    let wanted = format!(
        "$4\r\ntype\r\n$4\r\nenum\r\n$5\r\nflags\r\n*0\r\n$5\r\nalias\r\n$25\r\n{OLD_NAME}\r\n\
        $6\r\nvalues\r\n*3\r\n$2\r\nno\r\n$3\r\nyes\r\n$8\r\nif-empty\r\n"
    );
    assert!(shown.contains(&wanted), "{shown}");
}

#[test]
fn all_servers_see_it() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut primary, mut replica] = [0, 1].map(|at| servers[at].connect(""));
    switch(&mut replica, "yes");
    wait_for(&mut replica, "CLUSTER NODES", " myself,slave,nofailover ");
    wait_for(&mut primary, "CLUSTER NODES", " slave,nofailover ");
    switch(&mut primary, "yes");
    wait_for(&mut primary, "CLUSTER NODES", " myself,master,nofailover ");
    wait_for(&mut replica, "CLUSTER NODES", " master,nofailover ");
    for connection in [&mut primary, &mut replica] {
        switch(connection, "no");
    }
    wait_for(&mut primary, "CLUSTER NODES", " slave ");
    wait_for(&mut replica, "CLUSTER NODES", " master ");
}

#[test]
fn a_replica_does_not_take_over_by_itself() {
    let servers = start_cluster_with_replicas(3, &[0]);
    let [mut primary, mut replica] = [0, 3].map(|at| servers[at].connect(""));
    run(&mut primary, "SET bar 1", OK);
    run(&mut primary, "WAIT 1 5000", b":1\r\n");
    switch(&mut replica, "yes");
    servers[0].kill();
    wait_for(&mut replica, "CLUSTER NODES", " master,fail ");
    let end = Instant::now() + LONGER_THAN_AN_ELECTION;
    while Instant::now() < end {
        let shown = ask(&mut replica, "INFO replication");
        assert!(shown.contains("role:slave"), "{shown}");
        sleep(PAUSE);
    }
    switch(&mut replica, "if-empty");
    wait_for(&mut replica, "INFO replication", "role:master");
}

#[test]
fn a_replica_still_takes_over_by_hand() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut primary, mut replica] = [0, 1].map(|at| servers[at].connect(""));
    switch(&mut replica, "yes");
    run(&mut replica, "CLUSTER FAILOVER", OK);
    wait_for(&mut replica, "INFO replication", "role:master");
    wait_for(&mut primary, "INFO replication", "role:slave");
}
