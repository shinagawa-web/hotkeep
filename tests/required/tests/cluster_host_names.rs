use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, free_port, request, run, start_cluster, start_server};
use support::{start_cluster_with_replicas, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(10);
const NAME: &str = "cluster-announce-hostname";
const KIND: &str = "cluster-preferred-endpoint-type";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != "+PONG") {
        lines.push(receive_line(connection));
    }
    lines.pop();
    lines.join(" ")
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

fn set(connection: &mut Connection, name: &str, value: &str) {
    let line = [
        b"CONFIG",
        b"SET" as &[u8],
        name.as_bytes(),
        value.as_bytes(),
    ];
    connection.send(&request(&line));
    connection.expect_reply(OK);
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    let (length, size) = (name.len(), value.len());
    let reply = format!("*2\r\n${length}\r\n{name}\r\n${size}\r\n{value}\r\n");
    run(connection, &format!("CONFIG GET {name}"), reply.as_bytes());
}

fn expect_refused(connection: &mut Connection, name: &str, value: &str, reason: &str) {
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{name}') - {reason}\r\n");
    let line = [
        b"CONFIG",
        b"SET" as &[u8],
        name.as_bytes(),
        value.as_bytes(),
    ];
    connection.send(&request(&line));
    connection.expect_reply(error.as_bytes());
}

fn start_named(name: &str, kind: &str) -> OwnServer {
    let port = free_port().unwrap().to_string();
    let arguments = ["--cluster-enabled", "yes", "--cluster-port", &port];
    let named = ["--cluster-announce-hostname", name];
    let chosen = ["--cluster-preferred-endpoint-type", kind];
    start_server_with(&[&arguments[..], &named, &chosen].concat(), &[])
}

fn start_two() -> ([OwnServer; 2], [Connection; 2], [String; 2]) {
    let servers: [OwnServer; 2] = start_cluster(2).try_into().ok().unwrap();
    let mut connections = [0, 1].map(|at| servers[at].connect(""));
    set(&mut connections[1], NAME, "two.example");
    wait_for(&mut connections[0], "CLUSTER NODES", ",two.example master");
    let ids = [0, 1].map(|at| ask(&mut connections[at], "CLUSTER MYID"));
    let ids = ids.map(|id| id.split_once(' ').unwrap().1.to_string());
    (servers, connections, ids)
}

#[test]
fn both_settings_can_be_read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, NAME, "");
    expect_setting(&mut connection, KIND, "ip");
    let long = "a".repeat(255);
    for name in ["a.b-C.9", &long, ""] {
        set(&mut connection, NAME, name);
        expect_setting(&mut connection, NAME, name);
    }
    for (kind, shown) in [
        ("hostname", "hostname"),
        ("Unknown-Endpoint", "unknown-endpoint"),
        ("IP", "ip"),
    ] {
        set(&mut connection, KIND, kind);
        expect_setting(&mut connection, KIND, shown);
    }
    let reason = "Hostnames must be less than 256 characters";
    expect_refused(&mut connection, NAME, &(long + "a"), reason);
    for name in ["a_b", "a b", "é"] {
        let reason = "Hostnames may only contain alphanumeric characters, hyphens or dots";
        expect_refused(&mut connection, NAME, name, reason);
    }
    for kind in ["", "name"] {
        let reason = "argument(s) must be one of the following: ip, hostname, unknown-endpoint";
        expect_refused(&mut connection, KIND, kind, reason);
    }
    expect_setting(&mut connection, NAME, "");
    expect_setting(&mut connection, KIND, "ip");
}

#[test]
fn both_can_be_given_at_the_start() {
    let server = start_named("first.example", "hostname");
    let mut connection = server.connect("");
    expect_setting(&mut connection, NAME, "first.example");
    expect_setting(&mut connection, KIND, "hostname");
    run(&mut connection, "CLUSTER ADDSLOTS 1", OK);
    let nodes = ask(&mut connection, "CLUSTER NODES");
    assert!(nodes.contains(",first.example myself,master"), "{nodes}");
    let slots = ask(&mut connection, "CLUSTER SLOTS");
    assert!(slots.contains(" $13 first.example :"), "{slots}");
}

#[test]
fn slots_and_shards_show_the_chosen_endpoint() {
    let (servers, mut connections, [_, id]) = start_two();
    let port = servers[1].port();
    let [first, _] = &mut connections;
    let ip = "$9 127.0.0.1";
    let name = "$11 two.example";
    let steps = [
        ("ip", ip, format!("*2 $8 hostname {name}"), ip),
        ("hostname", name, format!("*2 $2 ip {ip}"), name),
        (
            "unknown-endpoint",
            "$-1",
            format!("*4 $2 ip {ip} $8 hostname {name}"),
            "$0 ",
        ),
    ];
    for (kind, endpoint, details, in_shards) in steps {
        set(first, KIND, kind);
        let slots = ask(first, "CLUSTER SLOTS");
        let wanted = format!("*3 :8192 :16383 *4 {endpoint} :{port} $40 {id} {details}");
        assert!(slots.ends_with(&wanted), "{wanted} is not in {slots}");
        let shards = ask(first, "CLUSTER SHARDS");
        let wanted = format!(
            "*16 $2 id $40 {id} $4 port :{port} $2 ip {ip} \
            $8 endpoint {in_shards} $8 hostname {name} $4 role $6 master"
        );
        assert!(shards.contains(&wanted), "{wanted} is not in {shards}");
    }
    ask(first, "HELLO 3");
    let slots = ask(first, "CLUSTER SLOTS");
    let wanted = format!("*4 _ :{port} $40 {id} %2 $2 ip {ip} $8 hostname {name}");
    assert!(slots.ends_with(&wanted), "{wanted} is not in {slots}");
}

#[test]
fn a_server_without_a_name_is_shown_as_unknown() {
    let (servers, mut connections, [id, _]) = start_two();
    let port = servers[0].port();
    let [first, second] = &mut connections;
    for connection in [&mut *first, second] {
        set(connection, KIND, "hostname");
        let slots = ask(connection, "CLUSTER SLOTS");
        let wanted = format!("*4 $1 ? :{port} $40 {id} *2 $2 ip $9 127.0.0.1");
        assert!(slots.contains(&wanted), "{wanted} is not in {slots}");
        let shards = ask(connection, "CLUSTER SHARDS");
        let wanted = "$2 ip $9 127.0.0.1 $8 endpoint $1 ? $4 role";
        assert!(shards.contains(wanted), "{shards}");
    }
    let error = format!("-MOVED 0 ?:{port}\r\n");
    run(second, "GET {3560}", error.as_bytes());
}

#[test]
fn moved_and_ask_name_the_chosen_endpoint() {
    let (servers, mut connections, ids) = start_two();
    let port = servers[1].port();
    let [first, second] = &mut connections;
    let line = format!("CLUSTER SETSLOT 0 MIGRATING {}", ids[1]);
    run(first, &line, OK);
    let line = format!("CLUSTER SETSLOT 0 IMPORTING {}", ids[0]);
    run(second, &line, OK);
    for (kind, endpoint) in [
        ("ip", "127.0.0.1"),
        ("hostname", "two.example"),
        ("unknown-endpoint", ""),
    ] {
        set(first, KIND, kind);
        let error = format!("-MOVED 12182 {endpoint}:{port}\r\n");
        run(first, "GET foo", error.as_bytes());
        let error = format!("-ASK 0 {endpoint}:{port}\r\n");
        run(first, "GET {3560}", error.as_bytes());
    }
}

#[test]
fn names_reach_all_servers_and_can_change() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let mut connections: Vec<_> = servers.iter().map(|server| server.connect("")).collect();
    let long = "b".repeat(250);
    for name in ["a", "exactly-20-characters", &long, "last.example"] {
        for (number, connection) in connections.iter_mut().enumerate() {
            set(connection, NAME, &format!("{name}{number}"));
        }
        for connection in &mut connections {
            for number in 0..3 {
                wait_for(connection, "CLUSTER NODES", &format!(",{name}{number} "));
            }
        }
    }
    set(&mut connections[2], NAME, "");
    let deadline = Instant::now() + LONGEST_WAIT;
    while ask(&mut connections[0], "CLUSTER NODES").contains("last.example2") {
        assert!(Instant::now() < deadline, "the name stays");
        sleep(PAUSE);
    }
}

#[test]
fn a_new_name_is_shown_in_the_same_transaction() {
    let server = start_named("old", "hostname");
    let mut connection = server.connect("");
    run(&mut connection, "CLUSTER ADDSLOTS 1", OK);
    run(&mut connection, "MULTI", OK);
    let change = format!("CONFIG SET {NAME} newer");
    for line in ["CLUSTER SLOTS", &change, "CLUSTER SLOTS"] {
        run(&mut connection, line, b"+QUEUED\r\n");
    }
    let replies = ask(&mut connection, "EXEC");
    let (before, after) = replies.split_once("+OK").expect("no reply to CONFIG SET");
    assert!(before.contains("$3 old :"), "{before}");
    assert!(after.contains("$5 newer :"), "{after}");
}
