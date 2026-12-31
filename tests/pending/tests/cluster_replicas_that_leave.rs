use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_cluster_with_replicas};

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

fn wait_for(connection: &mut Connection, line: &str, is_met: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met(&ask(connection, line)) {
        assert!(Instant::now() < deadline, "{line} takes too long");
        sleep(PAUSE);
    }
}

fn start() -> (Vec<OwnServer>, [Connection; 2]) {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut connections = [0, 1].map(|number| servers[number].connect(&format!("{number}: ")));
    run(&mut connections[0], "SET key value", OK);
    run(&mut connections[0], "WAIT 1 0", b":1\r\n");
    (servers, connections)
}

#[test]
fn a_replica_with_keys_refuses_to_flush_its_slots_as_a_replica() {
    let (_servers, [_, mut replica]) = start();
    let error = b"-ERR Please use FLUSHSLOTS only with primaries.\r\n";
    run(&mut replica, "CLUSTER FLUSHSLOTS", error);
}

#[test]
fn a_replica_leaves_its_primary_without_its_keys() {
    let (_servers, [mut primary, mut replica]) = start();
    let shard = ask(&mut primary, "CLUSTER MYSHARDID");
    assert_eq!(ask(&mut replica, "CLUSTER MYSHARDID"), shard);
    run(&mut replica, "CLUSTER REPLICATE no One", OK);
    run(&mut replica, "DBSIZE", b":0\r\n");
    assert_ne!(ask(&mut replica, "CLUSTER MYSHARDID"), shard);
    wait_for(&mut replica, "INFO replication", |text| {
        text.contains("role:master")
    });
    wait_for(&mut primary, "CLUSTER NODES", |text| {
        text.matches(" master ").count() == 1 && !text.contains("slave")
    });
    wait_for(&mut primary, "INFO replication", |text| {
        text.contains("connected_slaves:0")
    });
    run(&mut primary, "SET key other", OK);
    run(&mut primary, "CLUSTER REPLICATE NO ONE", OK);
    run(&mut primary, "GET key", &bulk(b"other"));
    run(&mut replica, "DBSIZE", b":0\r\n");
}

#[test]
fn replicate_takes_one_node_or_no_one() {
    let (_servers, [mut primary, mut replica]) = start();
    let id = ask(&mut primary, "CLUSTER MYID");
    let error = b"-ERR unknown subcommand or wrong number of arguments for 'REPLICATE'. \
        Try CLUSTER HELP.\r\n";
    for words in ["NO TWO", "NO ONE x", "x ONE", &format!("{id} x")] {
        let line = format!("CLUSTER REPLICATE {words}");
        run(&mut primary, &line, error);
        run(&mut replica, &line, error);
    }
    run(
        &mut replica,
        "CLUSTER REPLICATE NO",
        b"-ERR Unknown node NO\r\n",
    );
}

#[test]
fn a_script_does_not_leave_a_primary() {
    let (_servers, [_, mut replica]) = start();
    let script = b"return server.call('CLUSTER', 'REPLICATE', 'NO', 'ONE')";
    replica.send(&request(&[b"EVAL", script, b"0"]));
    replica.expect_reply(
        b"-ERR This Valkey command is not allowed from script script: on @user_script:1.\r\n",
    );
    run(&mut replica, "DBSIZE", b":1\r\n");
}
