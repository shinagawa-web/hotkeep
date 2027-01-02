use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, free_port, run, set_many, start_server};
use support::{start_cluster_with_replicas, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 4000;
const SIZE: usize = 100;
const END: &str = "$3\r\nend\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LOADING: &[u8] = b"-LOADING Valkey is loading the dataset in memory\r\n";
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";

fn ask(connection: &mut Connection, line: &str) -> String {
    connection.send(format!("{line}\r\nECHO end\r\n").as_bytes());
    let mut reply = Vec::new();
    while !reply.ends_with(END.as_bytes()) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, is_there: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = ask(connection, line);
        if is_there(&reply) {
            return;
        }
        assert!(Instant::now() < deadline, "{line} still shows {reply}");
        sleep(PAUSE);
    }
}

fn expect_info(connection: &mut Connection, section: &str, line: &str) {
    let line = format!("{line}\r\n");
    wait_for(connection, &format!("INFO {section}"), |text| {
        text.contains(&line)
    });
}

fn has_info(connection: &mut Connection, section: &str, lines: &[&str]) {
    let text = ask(connection, &format!("INFO {section}"));
    for line in lines {
        assert!(text.contains(&format!("{line}\r\n")), "no {line} in {text}");
    }
}

fn offset(connection: &mut Connection) -> String {
    let text = ask(connection, "INFO replication");
    let mut lines = text.lines();
    let line = lines.find(|line| line.starts_with("slave_repl_offset:"));
    line.unwrap().into()
}

fn delay(replica: &mut Connection, time: &str) {
    ask(
        replica,
        "CONFIG SET loading-process-events-interval-bytes 1024",
    );
    run(replica, &format!("CONFIG SET key-load-delay {time}"), OK);
}

fn end_copy(replica: &mut Connection) {
    delay(replica, "0");
    expect_info(replica, "replication", "master_link_status:up");
    has_info(replica, "persistence", &["loading:0", "async_loading:0"]);
    has_info(replica, "replication", &["master_sync_in_progress:0"]);
    run(replica, "PING", PONG);
}

fn copy_again(primary: &mut Connection, replica: &mut Connection) {
    delay(replica, "1000");
    ask(replica, "CONFIG SET dual-channel-replication-enabled no");
    run(primary, "CONFIG SET repl-backlog-size 16384", OK);
    run(primary, "MULTI", OK);
    run(primary, "CLIENT KILL TYPE replica", QUEUED);
    let value = "w".repeat(SIZE);
    for number in 0..400 {
        run(primary, &format!("SET {{a}}{number} {value}"), QUEUED);
    }
    ask(primary, "EXEC");
    expect_info(replica, "persistence", "async_loading:1");
}

fn start() -> (OwnServer, Connection, OwnServer, Connection) {
    let first = start_server();
    let second = start_server();
    let mut primary = first.connect("primary: ");
    let replica = second.connect("replica: ");
    set_many(&mut primary, "{a}", 0..KEYS, SIZE);
    (first, primary, second, replica)
}

fn follow(replica: &mut Connection, primary: &OwnServer) {
    let port = primary.port();
    run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
}

#[test]
fn a_replica_without_data_refuses_during_the_copy() {
    let (first, _primary, second, mut replica) = start();
    let mut other = second.connect("transaction: ");
    run(&mut other, "MULTI", OK);
    run(&mut other, "GET {a}1", QUEUED);
    delay(&mut replica, "1000");
    follow(&mut replica, &first);
    expect_info(&mut replica, "persistence", "loading:1");
    for line in [
        "GET {a}1",
        "PING",
        "DBSIZE",
        "EVAL return(1) 0",
        "SAVE",
        "REPLICAOF NO ONE",
    ] {
        run(&mut replica, line, LOADING);
    }
    run(&mut replica, "SET x 1", READ_ONLY);
    run(
        &mut replica,
        "CONFIG GET maxmemory-samples",
        b"*2\r\n$17\r\nmaxmemory-samples\r\n$1\r\n5\r\n",
    );
    run(&mut replica, "SELECT 0", OK);
    run(&mut replica, "MULTI", OK);
    run(&mut replica, "GET {a}1", LOADING);
    let failed = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut replica, "EXEC", failed);
    run(
        &mut other,
        "EXEC",
        b"-EXECABORT Transaction discarded because of: \
          LOADING Valkey is loading the dataset in memory\r\n",
    );
    has_info(&mut replica, "persistence", &["async_loading:0"]);
    assert!(ask(&mut replica, "INFO persistence").contains("loading_start_time:"));
    let lines = ["master_sync_in_progress:1", "master_link_status:down"];
    has_info(&mut replica, "replication", &lines);
    assert!(ask(&mut replica, "ROLE").contains("$4\r\nsync\r\n:-1\r\n"));
    end_copy(&mut replica);
    run(&mut replica, "DBSIZE", b":4000\r\n");
}

#[test]
fn a_replica_with_a_copy_answers_from_it_during_the_next() {
    let (first, mut primary, _second, mut replica) = start();
    follow(&mut replica, &first);
    expect_info(&mut replica, "replication", "master_link_status:up");
    let old = ask(&mut primary, "GET {a}1");
    wait_for(&mut replica, "GET {a}1", |reply| reply == old);
    let before = offset(&mut replica);
    copy_again(&mut primary, &mut replica);
    assert_eq!(ask(&mut replica, "GET {a}1"), old);
    run(&mut replica, "PING", PONG);
    run(&mut replica, "DBSIZE", b":4000\r\n");
    run(&mut replica, "SET x 1", READ_ONLY);
    run(&mut replica, "EVAL return(1) 0", b":1\r\n");
    run(&mut replica, "MULTI", OK);
    run(&mut replica, "GET missing", QUEUED);
    run(&mut replica, "EXEC", &[b"*1\r\n", MISSING].concat());
    has_info(&mut replica, "persistence", &["loading:0"]);
    assert!(ask(&mut replica, "INFO persistence").contains("loading_start_time:"));
    has_info(
        &mut replica,
        "replication",
        &["master_sync_in_progress:1", &before],
    );
    end_copy(&mut replica);
    let new = bulk("w".repeat(SIZE).as_bytes());
    run(&mut replica, "GET {a}1", &new);
}

fn is_listed(connection: &mut Connection, id: &str) -> bool {
    ask(connection, "CLUSTER SLOTS").contains(id)
}

fn is_loading(shards: &str) -> bool {
    shards.contains("$7\r\nloading\r\n")
}

#[test]
fn a_cluster_hides_a_replica_without_data() {
    let first = start_cluster_with_replicas(1, &[]).pop().unwrap();
    let bus_port = free_port().unwrap().to_string();
    let second = start_server_with(
        &[
            "--cluster-enabled",
            "yes",
            "--cluster-port",
            &bus_port,
            "--cluster-config-file",
            "nodes.conf",
            "--cluster-node-timeout",
            "2000",
        ],
        &[],
    );
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    set_many(&mut primary, "{a}", 0..KEYS, SIZE);
    let port = second.port();
    let meet = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
    run(&mut primary, &meet, OK);
    let of = |connection: &mut Connection| ask(connection, "CLUSTER MYID")[5..45].to_string();
    let (primary_id, id) = (of(&mut primary), of(&mut replica));
    wait_for(&mut replica, "CLUSTER NODES", |nodes| {
        nodes.contains(&primary_id) && !nodes.contains("handshake")
    });
    delay(&mut replica, "1000");
    run(&mut replica, &format!("CLUSTER REPLICATE {primary_id}"), OK);
    expect_info(&mut replica, "persistence", "loading:1");
    for connection in [&mut primary, &mut replica] {
        wait_for(connection, "CLUSTER SHARDS", is_loading);
        assert!(!is_listed(connection, &id));
        assert!(ask(connection, "CLUSTER NODES").contains("slave"));
    }
    end_copy(&mut replica);
    for connection in [&mut primary, &mut replica] {
        wait_for(connection, "CLUSTER SHARDS", |shards| !is_loading(shards));
        wait_for(connection, "CLUSTER SLOTS", |slots| slots.contains(&id));
    }
    copy_again(&mut primary, &mut replica);
    for connection in [&mut primary, &mut replica] {
        assert!(!is_loading(&ask(connection, "CLUSTER SHARDS")));
        assert!(is_listed(connection, &id));
    }
    end_copy(&mut replica);
}
