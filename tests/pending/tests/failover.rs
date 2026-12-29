use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_REPLICAS: &[u8] = b"-ERR FAILOVER requires connected replicas.\r\n";
const NOT_A_REPLICA: &[u8] = b"-ERR FAILOVER target HOST and PORT is not a replica.\r\n";
const FORCE_NEEDS_MORE: &[u8] =
    b"-ERR FAILOVER with force option requires both a timeout and target HOST and IP.\r\n";

struct Pair {
    primary: OwnServer,
    replica: OwnServer,
    first: Connection,
    second: Connection,
}

fn words(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2])
        .unwrap()
        .parse::<usize>();
    match (reply[0], size) {
        (b'$', Ok(size)) => reply.extend(connection.receive_exactly(size + 2)),
        (b'*', Ok(size)) => {
            for _ in 0..size {
                reply.extend(receive(connection));
            }
        }
        _ => {}
    }
    reply
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    connection.send(&words(line));
    receive(connection)
}

fn field(connection: &mut Connection, section: &str, name: &str) -> String {
    let reply = String::from_utf8(answer(connection, &format!("INFO {section}"))).unwrap();
    let mut fields = reply.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {reply}"))
        .1
        .into()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "waited in vain until {what}");
        sleep(PAUSE);
    }
}

fn wait_for_field(connection: &mut Connection, name: &str, value: &str) {
    wait_until(&format!("{name} is {value}"), || {
        field(connection, "replication", name) == value
    });
}

fn wait_for_value(connection: &mut Connection, key: &str, value: &str) {
    wait_until(&format!("{key} is {value}"), || {
        answer(connection, &format!("GET {key}")) == bulk(value.as_bytes())
    });
}

fn start_pair() -> Pair {
    let [primary, replica] = [start_server(), start_server()];
    let mut first = primary.connect("first: ");
    let mut second = replica.connect("second: ");
    follow(&mut first, &primary, &mut second);
    Pair {
        primary,
        replica,
        first,
        second,
    }
}

fn follow(first: &mut Connection, primary: &OwnServer, second: &mut Connection) {
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(second, &line, OK);
    wait_for_field(second, "master_link_status", "up");
    run(first, "SET started yes", OK);
    wait_for_value(second, "started", "yes");
    wait_until("the replica is online", || {
        field(first, "replication", "slave0").contains("state=online")
    });
}

fn expect_changed_roles(pair: &mut Pair) {
    wait_for_field(&mut pair.first, "role", "slave");
    wait_for_field(&mut pair.second, "role", "master");
    wait_for_field(&mut pair.first, "master_link_status", "up");
    let port = field(&mut pair.first, "replication", "master_port");
    assert_eq!(port, pair.replica.port().to_string());
    wait_for_field(&mut pair.second, "master_failover_state", "no-failover");
    run(&mut pair.first, "SET after 1", READ_ONLY);
    run(&mut pair.second, "SET after 1", OK);
    wait_for_value(&mut pair.first, "after", "1");
}

fn hold_replica(pair: &mut Pair) {
    pair.replica.pause();
    run(&mut pair.first, "SET unseen 1", OK);
}

#[test]
fn primary_and_replica_change_roles() {
    let mut pair = start_pair();
    run(&mut pair.first, "SET before 1", OK);
    run(&mut pair.first, "FAILOVER", OK);
    expect_changed_roles(&mut pair);
    run(&mut pair.second, "GET before", &bulk(b"1"));
}

#[test]
fn no_acknowledged_write_is_lost() {
    let mut pair = start_pair();
    let written = AtomicUsize::new(0);
    let mut writer = pair.primary.connect("writer: ");
    scope(|scope| {
        let writes = scope.spawn(|| {
            loop {
                let number = written.load(Ordering::Relaxed);
                let reply = answer(&mut writer, &format!("SET key:{number} {number}"));
                if reply != OK {
                    return reply;
                }
                written.store(number + 1, Ordering::Relaxed);
            }
        });
        wait_until("many keys are written", || {
            written.load(Ordering::Relaxed) >= 200
        });
        run(&mut pair.first, "FAILOVER", OK);
        assert_eq!(writes.join().unwrap(), READ_ONLY);
    });
    wait_for_field(&mut pair.second, "role", "master");
    let count = written.into_inner();
    for number in 0..count {
        let value = bulk(number.to_string().as_bytes());
        run(&mut pair.second, &format!("GET key:{number}"), &value);
    }
    run(&mut pair.second, &format!("GET key:{count}"), MISSING);
    expect_changed_roles(&mut pair);
    let size = format!(":{}\r\n", count + 2);
    run(&mut pair.first, "DBSIZE", size.as_bytes());
}

#[test]
fn the_replica_named_after_to_becomes_primary() {
    let mut pair = start_pair();
    let other = start_server();
    let mut third = other.connect("third: ");
    follow(&mut pair.first, &pair.primary, &mut third);
    wait_until("both replicas are online", || {
        let states = ["slave0", "slave1"].map(|name| field(&mut pair.first, "replication", name));
        states.iter().all(|state| state.contains("state=online"))
    });
    let port = pair.replica.port();
    let line = format!("FAILOVER TO 127.0.0.1 {port} TIMEOUT 4000");
    run(&mut pair.first, &line, OK);
    expect_changed_roles(&mut pair);
    assert_eq!(field(&mut third, "replication", "role"), "slave");
    wait_for_value(&mut third, "after", "1");
}

#[test]
fn abort_lets_held_writes_go_on() {
    let mut pair = start_pair();
    hold_replica(&mut pair);
    run(&mut pair.first, "FAILOVER", OK);
    wait_for_field(&mut pair.first, "master_failover_state", "waiting-for-sync");
    let running = b"-ERR FAILOVER already in progress.\r\n";
    run(&mut pair.first, "FAILOVER", running);
    run(&mut pair.first, "GET unseen", &bulk(b"1"));
    let mut writer = pair.primary.connect("writer: ");
    writer.send(&words("SET held 1"));
    writer.expect_nothing_more();
    run(&mut pair.first, "FAILOVER ABORT", OK);
    writer.expect_reply(OK);
    wait_for_field(&mut pair.first, "master_failover_state", "no-failover");
    assert_eq!(field(&mut pair.first, "replication", "role"), "master");
    pair.replica.go_on();
    wait_for_value(&mut pair.second, "held", "1");
    run(&mut pair.second, "SET a 1", READ_ONLY);
}

#[test]
fn a_timeout_ends_the_failover() {
    let mut pair = start_pair();
    hold_replica(&mut pair);
    let mut writer = pair.primary.connect("writer: ");
    let start = Instant::now();
    run(&mut pair.first, "FAILOVER TIMEOUT 300", OK);
    writer.send(&words("SET held 1"));
    writer.expect_reply(OK);
    assert!(start.elapsed() >= Duration::from_millis(290));
    wait_for_field(&mut pair.first, "master_failover_state", "no-failover");
    assert_eq!(field(&mut pair.first, "replication", "role"), "master");
    pair.replica.go_on();
    wait_for_value(&mut pair.second, "held", "1");
}

#[test]
fn force_does_not_wait_longer_than_the_timeout() {
    let mut pair = start_pair();
    hold_replica(&mut pair);
    let mut writer = pair.primary.connect("writer: ");
    let port = pair.replica.port();
    let line = format!("FAILOVER TO 127.0.0.1 {port} FORCE TIMEOUT 200");
    run(&mut pair.first, &line, OK);
    writer.send(&words("SET held 1"));
    wait_for_field(&mut pair.first, "role", "slave");
    let state = field(&mut pair.first, "replication", "master_failover_state");
    assert_eq!(state, "failover-in-progress");
    writer.expect_nothing_more();
    pair.replica.go_on();
    writer.expect_reply(READ_ONLY);
    expect_changed_roles(&mut pair);
    run(&mut pair.second, "GET started", &bulk(b"yes"));
    run(&mut pair.second, "GET held", MISSING);
}

#[test]
fn waiting_clients_are_told_of_the_change() {
    let mut pair = start_pair();
    let mut waiting = pair.primary.connect("waiting: ");
    waiting.send(&words("BLPOP nothing 0"));
    wait_until("the client waits", || {
        field(&mut pair.first, "clients", "blocked_clients") == "1"
    });
    run(&mut pair.first, "FAILOVER", OK);
    waiting.expect_reply(
        b"-UNBLOCKED force unblock from blocking operation, \
        instance state changed (master -> replica?)\r\n",
    );
    expect_changed_roles(&mut pair);
}

#[test]
fn failover_without_replicas() {
    let server = start_server();
    let mut connection = server.connect("");
    for line in [
        "FAILOVER",
        "FAILOVER TIMEOUT 100",
        "FAILOVER TO 127.0.0.1 1",
        "FAILOVER FORCE",
    ] {
        run(&mut connection, line, NO_REPLICAS);
    }
    let nothing = b"-ERR No failover in progress.\r\n";
    run(&mut connection, "FAILOVER ABORT", nothing);
    let too_small = b"-ERR FAILOVER timeout must be greater than 0\r\n";
    run(&mut connection, "FAILOVER TIMEOUT 0", too_small);
    run(&mut connection, "FAILOVER TIMEOUT -1", too_small);
    let no_number = b"-ERR value is not an integer or out of range\r\n";
    run(&mut connection, "FAILOVER TIMEOUT x", no_number);
    run(&mut connection, "FAILOVER TO 127.0.0.1 x", no_number);
    for line in [
        "FAILOVER x",
        "FAILOVER ABORT x",
        "FAILOVER TO 127.0.0.1",
        "FAILOVER TIMEOUT",
        "FAILOVER TO 127.0.0.1 1 TO 127.0.0.1 2",
    ] {
        run(&mut connection, line, SYNTAX);
    }
}

#[test]
fn refused_failovers_change_nothing() {
    let mut pair = start_pair();
    let is_replica = b"-ERR FAILOVER is not valid when server is a replica.\r\n";
    run(&mut pair.second, "FAILOVER", is_replica);
    let own = pair.primary.port();
    let line = format!("FAILOVER TO 127.0.0.1 {own}");
    run(&mut pair.first, &line, NOT_A_REPLICA);
    let port = pair.replica.port();
    for line in [
        "FAILOVER FORCE".into(),
        "FAILOVER FORCE TIMEOUT 100".into(),
        format!("FAILOVER TO 127.0.0.1 {port} FORCE"),
    ] {
        run(&mut pair.first, &line, FORCE_NEEDS_MORE);
    }
    let state = field(&mut pair.first, "replication", "master_failover_state");
    assert_eq!(state, "no-failover");
    run(&mut pair.first, "SET a 1", OK);
    wait_for_value(&mut pair.second, "a", "1");
}
