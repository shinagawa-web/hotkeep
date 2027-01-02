use std::io::copy;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, free_port, request, run, start_cluster};
use support::{start_cluster_with_replicas, start_server, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const LONGER_THAN_THE_TIMEOUT: Duration = Duration::from_secs(4);
const PAUSE: Duration = Duration::from_millis(10);
const IP: &str = "cluster-announce-ip";
const PORT: &str = "cluster-announce-port";
const BUS_PORT: &str = "cluster-announce-bus-port";
const NAME: &str = "cluster-announce-human-nodename";
const OTHER_ADDRESS: &str = "127.0.0.2";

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

fn set(connection: &mut Connection, pairs: &[(&str, &str)]) {
    let pairs = pairs.iter().flat_map(|(name, value)| [*name, *value]);
    let words: Vec<_> = ["CONFIG", "SET"].into_iter().chain(pairs).collect();
    connection.send(&array(&words));
    connection.expect_reply(OK);
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {name}"),
        &array(&[name, value]),
    );
}

fn expect_refused(connection: &mut Connection, name: &str, value: &str, reason: &str) {
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{name}') - {reason}\r\n");
    connection.send(&array(&["CONFIG", "SET", name, value]));
    connection.expect_reply(error.as_bytes());
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask(connection, "INFO server").contains("server_name:valkey")
}

fn start_alone(arguments: &[&str]) -> (OwnServer, u16) {
    let bus_port = free_port().unwrap();
    let port = bus_port.to_string();
    let start = [
        "--cluster-enabled",
        "yes",
        "--cluster-port",
        &port,
        "--cluster-node-timeout",
        "2000",
    ];
    (
        start_server_with(&[&start, arguments].concat(), &[]),
        bus_port,
    )
}

fn pass_on(from: TcpStream, to: TcpStream) {
    spawn(move || {
        let _ = copy(&mut &from, &mut &to);
        let _ = to.shutdown(Shutdown::Write);
    });
}

/// A port of another address through which the server can be reached too.
fn open_way_to(server: &OwnServer) -> String {
    let listener = TcpListener::bind((OTHER_ADDRESS, 0)).unwrap();
    let way = listener.local_addr().unwrap().port();
    let port = server.port();
    spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let Ok(own) = TcpStream::connect(("127.0.0.1", port)) else {
                continue;
            };
            pass_on(stream.try_clone().unwrap(), own.try_clone().unwrap());
            pass_on(own, stream);
        }
    });
    way.to_string()
}

fn expect_linked(connection: &mut Connection, count: usize) {
    let end = Instant::now() + LONGER_THAN_THE_TIMEOUT;
    while Instant::now() < end {
        let nodes = ask(connection, "CLUSTER NODES");
        assert!(!nodes.contains("fail"), "{nodes}");
        assert_eq!(nodes.matches('@').count(), count, "{nodes}");
        sleep(10 * PAUSE);
    }
}

#[test]
fn settings_can_be_read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    for (name, first, values) in [
        (IP, "", &["192.0.2.1", "2001:db8::1", ""][..]),
        (PORT, "0", &["1", "65535", "0"]),
        (BUS_PORT, "0", &["1", "65535", "0"]),
        (NAME, "", &["one", "a-b_c.d:e/f", ""]),
    ] {
        expect_setting(&mut connection, name, first);
        for value in values {
            set(&mut connection, &[(name, value)]);
            expect_setting(&mut connection, name, value);
        }
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in [PORT, BUS_PORT] {
        for value in ["-1", "65536"] {
            let reason = "argument must be between 0 and 65535 inclusive";
            expect_refused(&mut connection, name, value, reason);
        }
        let reason = "argument couldn't be parsed into an integer";
        expect_refused(&mut connection, name, "x", reason);
        expect_setting(&mut connection, name, "0");
    }
    for name in ["a!", "a b", "a\\b", "<a>"] {
        let reason = "Announced human node name contained invalid character";
        expect_refused(&mut connection, NAME, name, reason);
    }
    expect_setting(&mut connection, NAME, "");
    if !is_valkey(&mut connection) {
        for address in ["name.example", "1.2.3", "1.2.3.4:5"] {
            expect_refused(
                &mut connection,
                IP,
                address,
                "argument must be an IP address",
            );
        }
        expect_setting(&mut connection, IP, "");
    }
}

#[test]
fn settings_are_described() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in [IP, NAME] {
        let shown = ask(&mut connection, &format!("CONFIG INFO {name}"));
        let wanted = "$4 type $6 string $5 flags *0";
        assert!(shown.ends_with(wanted), "{shown}");
    }
    for name in [PORT, BUS_PORT] {
        let shown = ask(&mut connection, &format!("CONFIG INFO {name}"));
        let wanted = "$4 type $7 numeric $5 flags *0 $5 range *2 $1 0 $5 65535";
        assert!(shown.ends_with(wanted), "{shown}");
    }
}

#[test]
fn a_server_shows_what_it_announces() {
    let (server, bus_port) = start_alone(&[]);
    let mut connection = server.connect("");
    run(&mut connection, "CLUSTER ADDSLOTS 1", OK);
    let port = server.port();
    set(
        &mut connection,
        &[(IP, "192.0.2.1"), (PORT, "7000"), (BUS_PORT, "7001")],
    );
    wait_for(
        &mut connection,
        "CLUSTER NODES",
        " 192.0.2.1:7000@7001 myself,master ",
    );
    wait_for(
        &mut connection,
        "CLUSTER SLOTS",
        "*4 $9 192.0.2.1 :7000 $40 ",
    );
    wait_for(
        &mut connection,
        "CLUSTER SHARDS",
        "$4 port :7000 $2 ip $9 192.0.2.1 ",
    );
    set(&mut connection, &[(PORT, "0")]);
    let wanted = format!(" 192.0.2.1:{port}@7001 ");
    wait_for(&mut connection, "CLUSTER NODES", &wanted);
    set(&mut connection, &[(BUS_PORT, "0"), (IP, "2001:db8::1")]);
    let wanted = format!(" 2001:db8::1:{port}@{bus_port} ");
    wait_for(&mut connection, "CLUSTER NODES", &wanted);
    set(&mut connection, &[(IP, "")]);
    let wanted = format!(" :{port}@{bus_port} ");
    wait_for(&mut connection, "CLUSTER NODES", &wanted);
}

#[test]
fn a_place_can_be_given_at_the_start() {
    let arguments = [
        "--cluster-announce-ip",
        "192.0.2.7",
        "--cluster-announce-port",
        "7000",
        "--cluster-announce-bus-port",
        "7001",
        "--cluster-announce-human-nodename",
        "one",
    ];
    let (server, _) = start_alone(&arguments);
    let mut connection = server.connect("");
    expect_setting(&mut connection, IP, "192.0.2.7");
    expect_setting(&mut connection, NAME, "one");
    wait_for(
        &mut connection,
        "CLUSTER NODES",
        " 192.0.2.7:7000@7001 myself,",
    );
}

#[test]
fn the_others_use_the_announced_place() {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|at| servers[at].connect(""));
    let way = open_way_to(&servers[1]);
    set(&mut second, &[(IP, OTHER_ADDRESS), (PORT, &way)]);
    let wanted = format!("-MOVED 12182 {OTHER_ADDRESS}:{way}");
    wait_for(&mut first, "GET foo", &wanted);
    wait_for(
        &mut first,
        "CLUSTER NODES",
        &format!(" {OTHER_ADDRESS}:{way}@"),
    );
    expect_linked(&mut first, 2);
    expect_linked(&mut second, 2);
    set(&mut second, &[(IP, ""), (PORT, "0")]);
    let wanted = format!("-MOVED 12182 127.0.0.1:{}", servers[1].port());
    wait_for(&mut first, "GET foo", &wanted);
    expect_linked(&mut first, 2);
}

#[test]
fn servers_meet_when_one_announces_another_place() {
    let (first, _) = start_alone(&[]);
    let (second, bus_port) = start_alone(&[]);
    let way = open_way_to(&second);
    let [mut one, mut two] = [&first, &second].map(|server| server.connect(""));
    set(&mut two, &[(IP, OTHER_ADDRESS), (PORT, &way)]);
    let meet = format!("CLUSTER MEET 127.0.0.1 {} {bus_port}", second.port());
    run(&mut one, &meet, OK);
    let port = first.port();
    wait_for(
        &mut one,
        "CLUSTER NODES",
        &format!(" {OTHER_ADDRESS}:{way}@{bus_port} master - "),
    );
    wait_for(&mut two, "CLUSTER NODES", &format!(" 127.0.0.1:{port}@"));
    expect_linked(&mut one, 2);
    expect_linked(&mut two, 2);
}

#[test]
fn a_replica_follows_the_announced_place() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut primary, mut replica] = [0, 1].map(|at| servers[at].connect(""));
    let way = open_way_to(&servers[0]);
    set(&mut primary, &[(IP, OTHER_ADDRESS), (PORT, &way)]);
    let wanted = format!("master_host:{OTHER_ADDRESS} master_port:{way} ");
    wait_for(&mut replica, "INFO replication", &wanted);
    wait_for(&mut replica, "INFO replication", "master_link_status:up");
    run(&mut primary, "SET foo 1", OK);
    run(&mut replica, "READONLY", OK);
    wait_for(&mut replica, "GET foo", "$1 1");
}
